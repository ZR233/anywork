//! ACP materialization uses the original membership reservation and close owner.
use std::sync::Arc;

use crate::session::{AgentInstance, AgentRuntime, PreparedResources};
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
        let id = self.identity.thread_id.as_str();
        if state.close.closing
            || state.close.sealed_agents.contains_key(id)
            || self.resources.cancellation.is_cancelled()
        {
            return Err(ThreadAssemblyError::Closed);
        }
        let original = state
            .activation
            .creating
            .get(id)
            .and_then(|preparation| match &preparation.resources {
                PreparedResources::Acp(acp) => Some(acp),
                PreparedResources::Native(_) => None,
            })
            .is_some_and(|current| Arc::ptr_eq(current, &self.resources));
        if !original {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        Ok(())
    }

    /// Publication returns product membership, never a fabricated Native handle.
    pub(crate) fn publish(&self) -> Result<crate::AgentThreadIdentity, ThreadAssemblyError> {
        let mut state = self.owner.0.state();
        let id = self.identity.thread_id.as_str();
        self.validate_preparation(&state)?;
        state.members.insert_entry(
            id.into(),
            AgentInstance {
                identity: self.identity.clone(),
                binding: self.binding.clone(),
                runtime: AgentRuntime::Acp(self.resources.clone()),
            },
        );
        Ok(self.identity.clone())
    }
}

impl SessionRuntime {
    pub(crate) fn acp_roots_for_workspace(&self, workspace_id: &str) -> Vec<String> {
        let state = self.0.state();
        state
            .members
            .entries
            .values()
            .filter_map(|entry| match &entry.runtime {
                AgentRuntime::Acp(acp) if acp.workspace_id == workspace_id => {
                    Some(entry.identity.thread_id.to_string())
                }
                _ => None,
            })
            .chain(
                state
                    .activation
                    .creating
                    .iter()
                    .filter_map(|(id, preparation)| match &preparation.resources {
                        PreparedResources::Acp(acp) if acp.workspace_id == workspace_id => {
                            Some(id.clone())
                        }
                        _ => None,
                    }),
            )
            .chain(
                state.activation.failed_preparations.iter().filter_map(
                    |(id, failed)| match &failed.resources {
                        PreparedResources::Acp(acp) if acp.workspace_id == workspace_id => {
                            Some(id.clone())
                        }
                        _ => None,
                    },
                ),
            )
            .collect()
    }

    pub(crate) fn acp_identity(&self, thread_id: &str) -> Option<crate::AgentThreadIdentity> {
        let state = self.0.state();
        state
            .members
            .entries
            .get(thread_id)
            .map(|entry| entry.identity.clone())
            .or_else(|| {
                state
                    .activation
                    .creating
                    .get(thread_id)
                    .and_then(|preparation| preparation.identity.clone())
            })
            .or_else(|| {
                state
                    .activation
                    .failed_preparations
                    .get(thread_id)
                    .and_then(|failed| failed.identity.clone())
            })
    }
    pub(crate) fn resident_acp(
        &self,
        thread_id: &str,
    ) -> Result<Option<Arc<AcpResources>>, ThreadAssemblyError> {
        let state = self.0.state();
        if let Some(entry) = state.members.entries.get(thread_id) {
            return match &entry.runtime {
                AgentRuntime::Acp(acp) => Ok(Some(acp.clone())),
                AgentRuntime::Native(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                    backend: crate::AgentBackendKind::Native,
                }),
            };
        }
        let resources = state
            .activation
            .creating
            .get(thread_id)
            .map(|preparation| &preparation.resources)
            .or_else(|| {
                state
                    .activation
                    .failed_preparations
                    .get(thread_id)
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
        if state.close.closing || state.close.sealed_agents.contains_key(id) {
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
        let purpose =
            self.operation_close_purpose(id, crate::thread_assembler::ClosePurpose::Preserve);
        Self::close_acp_resources(acp, purpose, crate::thread_assembler::AcpCloseWait::Bounded)
            .await?;
        #[cfg(all(test, target_os = "linux"))]
        acp.retirement_pause.reach(id).await;
        // Close admission validates the target and fixes its root/child scope under
        // this same permit. The resource waits above must stay outside it.
        let _operation = self.acp_recovery_operation(id).await?;
        let mut state = self.0.state();
        if state.close.closing || state.close.sealed_agents.contains_key(id) {
            return Err(Self::acp_recovery_busy());
        }
        let retired = if state.members.entries.get(id).is_some_and(|entry| {
            matches!(&entry.runtime, AgentRuntime::Acp(current) if Arc::ptr_eq(current, acp))
        }) {
            // Keep by_agent so a materialized descendant can still find its parent.
            state.members.entries.remove(id);
            state.child_wake_leases.take_all(id)
        } else if !state.members.entries.contains_key(id)
            && !state.activation.creating.contains_key(id)
            && state.activation.failed_preparations.get(id).is_some_and(|failed| {
                matches!(&failed.resources, PreparedResources::Acp(current) if Arc::ptr_eq(current, acp))
            })
        {
            state.activation.failed_preparations.remove(id);
            state.child_wake_leases.take_all(id)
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
                    .members
                    .by_agent
                    .get(parent_agent)
                    .and_then(|thread| {
                        state
                            .members
                            .entries
                            .get(thread)
                            .map(|entry| entry.identity.clone())
                    })
                    .or_else(|| {
                        state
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
            Some(PreparedResources::Acp(resources.clone())),
        )?;
        self.0
            .state()
            .activation
            .creating
            .get_mut(identity.thread_id.as_str())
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

    pub(crate) fn publish_acp_child_resources(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let mut state = self.0.state();
        if state.close.closing
            || state.close.sealed_agents.contains_key(id)
            || state
                .activation
                .preparing_children
                .get(id)
                .is_some_and(|child| child.cancellation.is_cancelled())
        {
            return Err(ThreadAssemblyError::Closed);
        }
        if !state.members.entries.get(id).is_some_and(|entry| {
            matches!(&entry.runtime, AgentRuntime::Acp(acp) if !acp.cancellation.is_cancelled())
        }) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        // A cold ACP member has no new-child reservation.
        let unpublished = state.activation.unpublished_children.remove(id);
        drop(state);
        drop(unpublished);
        Ok(())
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
                .agent_services
                .as_ref()
                .ok_or(ThreadAssemblyError::Closed)?;
            let parent = services
                .events
                .member_identity(&identity.session_id, parent_agent)
                .ok_or(ThreadAssemblyError::Closed)?;
            let (_, binding, _) = services
                .events
                .agent_execution_identity(parent.thread_id.as_str())
                .ok_or(ThreadAssemblyError::Closed)?;
            (parent, matches!(binding, crate::AgentBinding::Native(_)))
        };
        let registry = Arc::downgrade(&self.0);
        let child = identity.clone();
        let generation = resources.generation.clone();
        resources.start_result_delivery(Arc::new(move |completed| {
            let registry = registry.clone();
            let parent = parent.clone();
            let child = child.clone();
            let generation = generation.clone();
            Box::pin(async move {
                let owner = SessionRuntime(registry.upgrade().ok_or(ThreadAssemblyError::Closed)?);
                let services = owner.0.state().agent_services.clone().ok_or(ThreadAssemblyError::Closed)?;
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
                let run = crate::studio::session_runtime::wake_leases::AcpRunKey::from(
                    completed.run,
                );
                if native {
                    let wake = owner.should_wake_parent_for_child(
                        parent.thread_id.as_str(),
                        child.thread_id.as_str(),
                        completed.result.is_err(),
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
                    use any_agent::thread::task::TaskStatus;
                    use pl_acp::session::schema::StopReason;

                    let status = match &completed.result {
                        Ok(response) if response.stop_reason == StopReason::EndTurn => TaskStatus::Succeeded,
                        Ok(response) if response.stop_reason == StopReason::Cancelled => TaskStatus::Cancelled,
                        _ => TaskStatus::Failed,
                    };
                    super::run_ref::publish_report(
                        core,
                        message,
                        [super::run_ref::acp(&generation, completed.run.instance, completed.run.sequence)],
                        status,
                    ).await?;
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
        if state.close.closing || state.close.sealed_agents.contains_key(thread_id) {
            return Err(ThreadAssemblyError::Closed);
        }
        let entry = state.members.entries.get(thread_id).ok_or_else(|| {
            if state.activation.creating.contains_key(thread_id) {
                ThreadAssemblyError::Preparing(thread_id.into())
            } else {
                ThreadAssemblyError::Closed
            }
        })?;
        if entry.identity.agent_id.as_str() != agent_id {
            return Err(ThreadAssemblyError::Identity(thread_id.into()));
        }
        match &entry.runtime {
            AgentRuntime::Acp(acp)
                if acp.instance == instance && !acp.cancellation.is_cancelled() =>
            {
                Ok(acp.clone())
            }
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::Identity(thread_id.into())),
            AgentRuntime::Native(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Native,
            }),
        }
    }
}

struct AcpChildReportHeader<'a> {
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
    let content_state = if content.truncated {
        "incomplete"
    } else if content.summary.is_empty() {
        "empty"
    } else {
        "complete"
    };
    let body = match (content.failed, content_state) {
        (true, "incomplete") if content.summary.is_empty() => {
            "（ACP 终态错误；正文采集不完整，未能安全恢复全文）".to_owned()
        }
        (true, "incomplete") => format!(
            "{}\n\n（ACP 终态错误；既有正文采集不完整，未能安全恢复全文）",
            content.summary
        ),
        (true, "empty") => "（ACP 终态错误；无正文）".to_owned(),
        (true, _) => format!(
            "{}\n\n（ACP 终态错误；以上为已完整采集正文）",
            content.summary
        ),
        (false, "incomplete") if content.summary.is_empty() => {
            "（ACP 终态采集不完整；未能安全恢复全文）".to_owned()
        }
        (false, "incomplete") => format!(
            "{}\n\n（ACP 既有终态采集不完整；未能安全恢复全文）",
            content.summary
        ),
        (false, "empty") => "（ACP 终态无文本内容）".to_owned(),
        (false, _) => content.summary.to_owned(),
    };
    let truncated_suffix = if content.truncated {
        " truncated=true"
    } else {
        ""
    };
    format!(
        "[child_report] childId={} backend=acp runInstance={} runSequence={} generation={} completionSequence={} reportRef={} status={} contentState={}{} runRef={}\n\n{}",
        header.child_id,
        header.run_instance,
        header.run_sequence,
        header.generation,
        header.completion_sequence,
        header.report_ref,
        header.status,
        content_state,
        truncated_suffix,
        super::run_ref::acp(header.generation, header.run_instance, header.run_sequence),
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

    fn render(failed: bool, summary: &str, truncated: bool) -> String {
        acp_child_report_context(
            AcpChildReportHeader {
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

    #[test]
    fn report_header_preserves_acp_identity_and_complete_text() {
        let report = render(false, "complete answer", false);
        assert!(report.contains(
            "runInstance=17 runSequence=23 generation=generation-z completionSequence=29 reportRef=studio.acp.child-a:generation-z:29 status=endTurn contentState=complete"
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
        assert!(complete.contains("status=error contentState=complete"));
        assert!(complete.contains("以上为已完整采集正文"));
        assert!(!complete.contains("vendor-internal-detail"));

        let empty = render(true, "", false);
        assert!(empty.contains("status=error contentState=empty"));
        assert!(empty.contains("ACP 终态错误；无正文"));

        let incomplete = render(true, "partial", true);
        assert!(incomplete.contains("status=error contentState=incomplete"));
        assert!(incomplete.contains("ACP 终态错误；既有正文采集不完整"));
    }
}
