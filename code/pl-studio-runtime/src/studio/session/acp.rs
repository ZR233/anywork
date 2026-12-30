//! ACP materialization uses the original membership reservation and close owner.
use pl_studio_session::members::AcpMemberHost;
use pl_studio_session::native_report::{ReportContent, ReportOutcome};
use std::sync::Arc;

use crate::session::{AgentRuntime, PreparedResources};
use crate::studio::runtime::acp_business::AcpResources;

use super::{Reservation, SessionRuntime, ThreadAssemblyError};

fn report_ref_prefix(agent_id: &str) -> String {
    format!("studio.acp.{}:{agent_id}:", agent_id.len())
}

fn completion_report_ref(
    agent_id: &str,
    generation: &str,
    sequence: u64,
) -> anyhow::Result<String> {
    use anyhow::Context as _;
    let sequence =
        std::num::NonZeroU64::new(sequence).context("ACP completion sequence must be nonzero")?;
    let pair = crate::studio::ids::GenerationSequence::new(generation, sequence)
        .context("ACP generation is not a canonical token")?;
    Ok(format!("{}{}", report_ref_prefix(agent_id), pair.encode()))
}

/// An ACP session may only know its latest completion. Do not activate it, replay a
/// prompt, or substitute a more recent result when that exact fact is unavailable.
pub(super) async fn read_resident_report(
    owner: &SessionRuntime,
    target: &crate::AgentThreadIdentity,
    report_ref: &str,
) -> anyhow::Result<Option<pl_acp::session::Completed>> {
    use anyhow::Context as _;

    let prefix = report_ref_prefix(target.agent_id.as_str());
    let suffix = report_ref
        .strip_prefix(&prefix)
        .context("reportRef does not identify an ACP completion for the authorized target")?;
    let pair = crate::studio::ids::GenerationSequence::parse(suffix)
        .context("reportRef has a non-canonical generation/sequence suffix")?;
    let generation = pair.generation().to_owned();
    let generation_id =
        uuid::Uuid::parse_str(pair.generation()).context("invalid ACP report generation")?;
    let sequence = pair.sequence().get();
    anyhow::ensure!(
        generation_id.to_string() == pair.generation()
            && completion_report_ref(target.agent_id.as_str(), pair.generation(), sequence)?
                == report_ref,
        "reportRef is not canonical for the authorized target"
    );

    let Some(resources) = owner
        .resident_acp(target.thread_id.as_str())?
        .filter(|resources| resources.generation == generation)
    else {
        return Ok(None);
    };
    let Ok(session) = resources.session() else {
        return Ok(None);
    };
    match session.snapshot().await {
        Ok(snapshot) => Ok(snapshot
            .last_completed
            .filter(|completed| completed.completion_sequence == sequence)),
        Err(pl_acp::session::Error::Closed) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) struct AcpPreparation {
    owner: SessionRuntime,
    _reservation: Reservation,
    identity: crate::AgentThreadIdentity,
    binding: crate::AgentBinding,
    pub(crate) resources: Arc<AcpResources>,
}

impl super::WorkspaceBindingAdmission for AcpPreparation {
    fn with_binding_admission<T>(
        &self,
        id: &str,
        handoff: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let state = self.owner.0.state();
        if self.identity.thread_id.as_str() != id {
            return Err(ThreadAssemblyError::Closed.into());
        }
        // Binding admission has always reported a stale preparation as Closed; publication
        // retains its Identity diagnostic. Both validate the same original resource owner.
        self.validate_preparation(&state)
            .map_err(|_| ThreadAssemblyError::Closed)?;
        handoff()
    }
}

impl AcpPreparation {
    /// Checks this reservation's original ACP resources under the session transaction lock.
    /// Successful task completion alone does not grant permission to hand off or publish.
    fn validate_preparation(&self, state: &super::State) -> Result<(), ThreadAssemblyError> {
        state
            .session
            .validate_acp_preparation(self.identity.thread_id.as_str(), self.resources.as_ref())
    }

    pub(crate) fn publish(&self, new_child: bool) -> Result<(), ThreadAssemblyError> {
        let unpublished = self.owner.0.state().session.publish_acp(
            &self.identity,
            self.binding.clone(),
            self.resources.clone(),
            new_child,
        )?;
        // Dropping the old workspace owner can release leases; never do it under state.
        drop(unpublished);
        Ok(())
    }
}

impl SessionRuntime {
    pub(crate) fn acp_roots_for_workspace(&self, workspace_id: &str) -> Vec<String> {
        let state = self.0.state();
        state
            .session
            .members
            .values()
            .filter_map(|entry| match &entry.runtime {
                AgentRuntime::Acp(acp) if acp.workspace_id == workspace_id => {
                    Some(entry.identity().thread_id.to_string())
                }
                _ => None,
            })
            .chain(
                state
                    .session
                    .activation
                    .preparations()
                    .filter_map(|(id, preparation)| match &preparation.resources {
                        PreparedResources::Acp(acp) if acp.workspace_id == workspace_id => {
                            Some(id.clone())
                        }
                        _ => None,
                    }),
            )
            .chain(
                state
                    .session
                    .activation
                    .failures()
                    .filter_map(|(id, failed)| match &failed.resources {
                        PreparedResources::Acp(acp) if acp.workspace_id == workspace_id => {
                            Some(id.clone())
                        }
                        _ => None,
                    }),
            )
            .collect()
    }

    pub(crate) fn acp_identity(&self, thread_id: &str) -> Option<crate::AgentThreadIdentity> {
        let state = self.0.state();
        state
            .session
            .members
            .get(thread_id)
            .map(|entry| entry.identity().clone())
            .or_else(|| {
                state
                    .session
                    .activation
                    .preparation(thread_id)
                    .and_then(|preparation| preparation.identity.clone())
            })
            .or_else(|| {
                state
                    .session
                    .activation
                    .failed(thread_id)
                    .and_then(|failed| failed.identity.clone())
            })
    }
    pub(crate) fn resident_acp(
        &self,
        thread_id: &str,
    ) -> Result<Option<Arc<AcpResources>>, ThreadAssemblyError> {
        let state = self.0.state();
        if let Some(entry) = state.session.members.get(thread_id) {
            return match &entry.runtime {
                AgentRuntime::Acp(acp) => Ok(Some(acp.clone())),
                AgentRuntime::Native(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                    backend: crate::AgentBackendKind::Native,
                }),
            };
        }
        let resources = state
            .session
            .activation
            .preparation(thread_id)
            .map(|preparation| &preparation.resources)
            .or_else(|| {
                state
                    .session
                    .activation
                    .failed(thread_id)
                    .map(|failed| &failed.resources)
            });
        match resources {
            Some(PreparedResources::Acp(acp)) => Ok(Some(acp.clone())),
            Some(PreparedResources::Native(_)) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Native,
            }),
            None => Ok(None),
        }
    }

    pub(crate) fn ensure_acp_recovery_admitted(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let state = self.0.state();
        if state.session.close.closing || state.session.close.sealed_agents.contains_key(id) {
            return Err(Self::acp_recovery_busy());
        }
        Ok(())
    }

    fn acp_recovery_busy() -> ThreadAssemblyError {
        ThreadAssemblyError::AcpClose(crate::StudioError::new(
            crate::StudioErrorCode::Busy,
            "ACP member admission is held by a lifecycle operation",
            true,
        ))
    }

    pub(crate) async fn acp_recovery_operation(
        &self,
        id: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, ThreadAssemblyError> {
        tokio::time::timeout(AcpResources::CLOSE_OBSERVATION, self.agent_operation(id))
            .await
            .map_err(|_| Self::acp_recovery_busy())
    }

    /// Reclaim one settled incarnation. A failed close leaves the same owner
    /// available for retry. The directory address remains usable by descendants.
    pub(crate) async fn retire_acp_instance(
        &self,
        id: &str,
        acp: &Arc<AcpResources>,
    ) -> Result<(), ThreadAssemblyError> {
        if !self
            .resident_acp(id)?
            .is_some_and(|current| Arc::ptr_eq(&current, acp))
        {
            return Ok(());
        }
        let purpose = self.operation_close_purpose(id, crate::session::ClosePurpose::Preserve);
        acp.clone()
            .close_member(purpose, crate::session::AcpCloseWait::Bounded)
            .await?;
        #[cfg(all(test, target_os = "linux"))]
        acp.retirement_pause.reach(id).await;
        // Close admission validates the target and fixes its root/child scope under
        // this same permit. The resource waits above must stay outside it.
        let _operation = self.acp_recovery_operation(id).await?;
        let mut state = self.0.state();
        if state.session.close.closing || state.session.close.sealed_agents.contains_key(id) {
            return Err(Self::acp_recovery_busy());
        }
        let retired = if state.session.members.finish_acp_retirement(id, acp.as_ref(), true).is_some() {
            state.session.child_wake_leases.take_all(id)
        } else if !state.session.members.contains_thread(id)
            && !state.session.activation.is_creating(id)
            && state.session.activation.failed(id).is_some_and(|failed| {
                matches!(&failed.resources, PreparedResources::Acp(current) if Arc::ptr_eq(current, acp))
            })
        {
            state.session.activation.take_failed(id);
            state.session.child_wake_leases.take_all(id)
        } else {
            Vec::new()
        };
        drop(state);
        drop(retired);
        Ok(())
    }
    pub(crate) fn prepare_acp(
        &self,
        identity: crate::AgentThreadIdentity,
        account_id: String,
        resources: Arc<AcpResources>,
    ) -> Result<AcpPreparation, ThreadAssemblyError> {
        if &identity.session_id != self.id() {
            return Err(ThreadAssemblyError::Identity(
                identity.thread_id.to_string(),
            ));
        }
        let _ = resources.thread_id.set(identity.thread_id.to_string());
        let parent = if let Some(parent_agent) = &identity.parent_agent_id {
            let parent = {
                let state = self.0.state();
                state
                    .session
                    .members
                    .thread_of(parent_agent)
                    .and_then(|thread| {
                        state
                            .session
                            .members
                            .get(thread)
                            .map(|entry| entry.identity().clone())
                    })
                    .or_else(|| {
                        state
                            .host
                            .agent_services
                            .as_ref()?
                            .events
                            .member_identity(&identity.session_id, parent_agent)
                    })
                    .ok_or_else(|| ThreadAssemblyError::Identity(identity.thread_id.to_string()))?
            };
            self.retain_directory_identity(&parent)?;
            Some(parent.thread_id.to_string())
        } else {
            None
        };
        let reservation = self.reserve_resources(
            identity.thread_id.as_str(),
            parent.as_deref(),
            Some((
                PreparedResources::Acp(resources.clone()),
                resources.cancellation.clone(),
            )),
        )?;
        self.0
            .state()
            .session
            .activation
            .preparation_mut(identity.thread_id.as_str())
            .expect("registered ACP preparation")
            .identity = Some(identity.clone());
        Ok(AcpPreparation {
            owner: self.clone(),
            _reservation: reservation,
            identity,
            binding: crate::AgentBinding::Acp(crate::AcpAgentConfig { account_id }),
            resources,
        })
    }

    pub(crate) async fn bind_acp_result_delivery(
        &self,
        identity: &crate::AgentThreadIdentity,
        resources: &Arc<AcpResources>,
    ) -> anyhow::Result<()> {
        let Some(parent_agent) = &identity.parent_agent_id else {
            return Ok(());
        };
        let (parent, native) = {
            let state = self.0.state();
            let services = state
                .host
                .agent_services
                .as_ref()
                .ok_or(ThreadAssemblyError::Closed)?;
            let (parent, backend) = services
                .events
                .member_execution(&identity.session_id, parent_agent)
                .ok_or(ThreadAssemblyError::Closed)?;
            (parent, backend == crate::AgentBackendKind::Native)
        };
        let registry = Arc::downgrade(&self.0);
        let child = identity.clone();
        let generation = resources.generation.clone();
        // Capture the physical recipient, not a later lookup by id: close may race
        // the final delivery, but a one-shot result must never fall back to Inbox.
        let direct = resources.direct_report.clone();
        resources.start_result_delivery(Arc::new(move |completed| {
            let registry = registry.clone();
            let parent = parent.clone();
            let child = child.clone();
            let generation = generation.clone();
            let direct = direct.clone();
            Box::pin(async move {
                let owner = SessionRuntime(registry.upgrade().ok_or(ThreadAssemblyError::Closed)?);
                let services = owner.0.state().host.agent_services.clone().ok_or(ThreadAssemblyError::Closed)?;
                let outcome = completion_outcome(&completed);
                let status_text = match &completed.result {
                    Ok(response) => serde_json::to_value(response.stop_reason)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .unwrap_or_else(|| format!("{:?}", response.stop_reason)),
                    Err(_) => "error".to_owned(),
                };
                let result = match &completed.result {
                    Ok(response) => serde_json::to_value(response)?,
                    Err(error) => serde_json::json!({"error": error}),
                };
                let report_ref = completion_report_ref(
                    child.agent_id.as_str(),
                    &generation,
                    completed.completion_sequence,
                )?;
                let payload_text = serde_json::to_string(&serde_json::json!({
                    "agentId": child.agent_id, "backend": "acp", "generation": generation,
                    "run": {"instance": completed.run.instance, "sequence": completed.run.sequence},
                    "completionSequence": completed.completion_sequence,
                    "runRef": super::run_ref::acp(&generation, completed.run.instance, completed.run.sequence),
                    "result": result, "summary": completed.summary, "truncated": completed.truncated,
                }))?;
                let context_text = acp_child_report_context(
                    AcpChildReportHeader {
                        child_id: child.agent_id.as_str(),
                        run_instance: completed.run.instance,
                        run_sequence: completed.run.sequence,
                        generation: &generation,
                        completion_sequence: completed.completion_sequence,
                        report_ref: &report_ref,
                        status: &status_text,
                        outcome,
                    },
                    AcpChildReportContent {
                        failed: completed.result.is_err(),
                        summary: &completed.summary,
                        truncated: completed.truncated,
                    },
                );
                let message = any_agent::thread::inbox::ThreadMessage {
                    kind: any_agent::context::AgentMessageKind::Report,
                    id: report_ref,
                    source_id: format!("agent:{}", child.thread_id),
                    payload: any_agent::context::OpaquePayload::text(payload_text),
                    context: vec![any_agent::context::ContextContent::Text { text: context_text.into() }],
                };
                let run = super::wake_leases::acp_run_key(
                    completed.run,
                );
                if let Some(recipient) = direct {
                    owner.settle_acp_child_wake_lease(child.thread_id.as_str(), run);
                    recipient.deliver_terminal(&message, outcome != ReportOutcome::Completed, completed.truncated);
                    Ok(())
                } else if native {
                    let wake = owner.should_wake_parent_for_child(
                        parent.thread_id.as_str(),
                        child.thread_id.as_str(),
                        outcome != ReportOutcome::Completed,
                    );
                    services
                        .deliver_parent_report(&owner, parent.thread_id.as_str(), message, wake)
                        .await?;
                    // Only this run's acquisition is settled, after the report and its wake landed.
                    owner.settle_acp_child_wake_lease(child.thread_id.as_str(), run);
                    Ok(())
                } else if let Some(resources) = owner.resident_acp(parent.thread_id.as_str())?
                    && let Some(core) = resources.program_owner.get()
                {
                    match super::run_ref::publish_report(
                        core,
                        message,
                        [super::run_ref::acp(&generation, completed.run.instance, completed.run.sequence)],
                        outcome.task_status(),
                    ).await {
                        Ok(()) => {}
                        // Account shutdown starts all member closes together. The parent's
                        // Program can be permanently closed before Session retires its row.
                        // Still try delivery first: sealing admission alone does not close
                        // the Inbox. Only a closed recipient in teardown owes no wake.
                        Err(any_agent::thread::ThreadError::Closed)
                            if resources.cancellation.is_cancelled() => {}
                        Err(error) => return Err(error.into()),
                    }
                    owner.settle_acp_child_wake_lease(child.thread_id.as_str(), run);
                    Ok(())
                } else {
                    // An unavailable parent can never be woken again, so nothing of this child is
                    // owed a wake any more.
                    owner.release_all_child_wake_leases(child.thread_id.as_str());
                    // Parent lookup from the child history remains available after retirement.
                    Ok(())
                }
            })
        })).await
    }

    /// Every control resolves the original runtime generation, not just AgentId.
    pub(crate) fn acp_resources(
        &self,
        thread_id: &str,
        agent_id: &str,
        instance: u64,
    ) -> Result<Arc<AcpResources>, ThreadAssemblyError> {
        let state = self.0.state();
        state
            .session
            .close
            .acp_for_control(
                &state.session.members,
                thread_id,
                agent_id,
                instance,
                state.session.activation.is_creating(thread_id),
            )
            .cloned()
    }
}

pub(super) fn completion_outcome(completed: &pl_acp::session::Completed) -> ReportOutcome {
    use pl_acp::session::schema::StopReason;

    match &completed.result {
        Ok(_) if completed.local_stop.is_some() => ReportOutcome::Cancelled,
        Ok(response) if response.stop_reason == StopReason::EndTurn => ReportOutcome::Completed,
        Ok(response) if response.stop_reason == StopReason::Cancelled => ReportOutcome::Cancelled,
        _ => ReportOutcome::Failed,
    }
}

struct AcpChildReportHeader<'a> {
    outcome: ReportOutcome,
    child_id: &'a str,
    run_instance: u64,
    run_sequence: u64,
    generation: &'a str,
    completion_sequence: u64,
    report_ref: &'a str,
    status: &'a str,
}

struct AcpChildReportContent<'a> {
    failed: bool,
    summary: &'a str,
    truncated: bool,
}

fn acp_child_report_context(
    header: AcpChildReportHeader<'_>,
    content: AcpChildReportContent<'_>,
) -> String {
    let content_state = ReportContent::new(content.summary, content.truncated);
    let body = match (content.failed, content_state) {
        (true, ReportContent::Incomplete) if content.summary.is_empty() => {
            "（ACP 终态错误；正文采集不完整，未能安全恢复全文）".to_owned()
        }
        (true, ReportContent::Incomplete) => format!(
            "{}\n\n（ACP 终态错误；既有正文采集不完整，未能安全恢复全文）",
            content.summary
        ),
        (true, ReportContent::Empty) => "（ACP 终态错误；无正文）".to_owned(),
        (true, _) => format!(
            "{}\n\n（ACP 终态错误；以上为已完整采集正文）",
            content.summary
        ),
        (false, ReportContent::Incomplete) if content.summary.is_empty() => {
            "（ACP 终态采集不完整；未能安全恢复全文）".to_owned()
        }
        (false, ReportContent::Incomplete) => format!(
            "{}\n\n（ACP 既有终态采集不完整；未能安全恢复全文）",
            content.summary
        ),
        (false, ReportContent::Empty) => "（ACP 终态无文本内容）".to_owned(),
        (false, _) => content.summary.to_owned(),
    };
    let truncated_suffix = if content.truncated {
        " truncated=true"
    } else {
        ""
    };
    let prefix = header.outcome.header(
        header.child_id,
        content_state,
        header.report_ref,
        &[super::run_ref::acp(
            header.generation,
            header.run_instance,
            header.run_sequence,
        )],
    );
    format!(
        "{prefix}backend=acp runInstance={} runSequence={} generation={} completionSequence={} status={}{}\n\n{}",
        header.run_instance,
        header.run_sequence,
        header.generation,
        header.completion_sequence,
        header.status,
        truncated_suffix,
        body
    )
}

#[cfg(test)]
mod acp_child_report_tests {
    use super::{AcpChildReportContent, AcpChildReportHeader, acp_child_report_context};

    #[test]
    fn shared_generation_sequence_codec_preserves_acp_report_ref_bytes() {
        let generation = uuid::Uuid::new_v4().to_string();
        let report_ref = super::completion_report_ref("agent-x", &generation, 29).unwrap();
        assert_eq!(report_ref, format!("studio.acp.7:agent-x:{generation}:29"));
    }

    #[test]
    fn local_stop_and_refusal_are_not_successful_completions() {
        use super::{ReportOutcome, completion_outcome};
        use pl_acp::session::{Completed, LocalStop, RunId, schema};

        let mut completed = Completed {
            run: RunId {
                instance: 1,
                sequence: 2,
            },
            completion_sequence: 3,
            local_stop: Some(LocalStop::User),
            result: Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
            summary: String::new(),
            truncated: false,
            text_performance: None,
            successful_prompt_window: None,
        };
        assert_eq!(completion_outcome(&completed), ReportOutcome::Cancelled);
        completed.local_stop = None;
        assert_eq!(completion_outcome(&completed), ReportOutcome::Completed);
        completed.result = Ok(schema::PromptResponse::new(schema::StopReason::Refusal));
        assert_eq!(completion_outcome(&completed), ReportOutcome::Failed);
        completed.result = Ok(schema::PromptResponse::new(schema::StopReason::Cancelled));
        assert_eq!(completion_outcome(&completed), ReportOutcome::Cancelled);
    }

    #[test]
    fn report_header_preserves_acp_identity_and_complete_text() {
        let report = render(false, "complete answer", false);
        assert!(report.starts_with(
            "[child_report] childId=child-a outcome=completed contentState=complete\nreportRef=studio.acp.child-a:generation-z:29\nrunRef=run.acp.v1.12:generation-z:17:23\nbackend=acp runInstance=17 runSequence=23 generation=generation-z completionSequence=29 status=endTurn"
        ));
        assert_eq!(report.matches("complete answer").count(), 1);
    }

    #[test]
    fn report_distinguishes_empty_and_truncated_text() {
        let empty = render(false, "", false);
        assert!(empty.contains("contentState=empty"));
        assert!(empty.contains("ACP 终态无文本内容"));

        let truncated = render(false, "prefix", true);
        assert!(truncated.contains("contentState=incomplete"));
        assert!(truncated.contains("未能安全恢复全文"));
        assert_eq!(truncated.matches("prefix").count(), 1);
    }

    #[test]
    fn failed_report_does_not_expose_vendor_diagnostic_and_marks_body_state() {
        let complete = render(true, "captured text", false);
        assert!(complete.contains("outcome=failed contentState=complete"));
        assert!(complete.contains("status=error"));
        assert!(complete.contains("以上为已完整采集正文"));
        assert!(!complete.contains("vendor-internal-detail"));

        let empty = render(true, "", false);
        assert!(empty.contains("outcome=failed contentState=empty"));
        assert!(empty.contains("status=error"));
        assert!(empty.contains("ACP 终态错误；无正文"));

        let incomplete = render(true, "partial", true);
        assert!(incomplete.contains("outcome=failed contentState=incomplete"));
        assert!(incomplete.contains("status=error"));
        assert!(incomplete.contains("ACP 终态错误；既有正文采集不完整"));
    }

    fn render(failed: bool, summary: &str, truncated: bool) -> String {
        acp_child_report_context(
            AcpChildReportHeader {
                outcome: if failed {
                    super::ReportOutcome::Failed
                } else {
                    super::ReportOutcome::Completed
                },
                child_id: "child-a",
                run_instance: 17,
                run_sequence: 23,
                generation: "generation-z",
                completion_sequence: 29,
                report_ref: "studio.acp.child-a:generation-z:29",
                status: if failed { "error" } else { "endTurn" },
            },
            AcpChildReportContent {
                failed,
                summary,
                truncated,
            },
        )
    }
}
