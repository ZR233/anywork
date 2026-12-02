//! Literal typed conversion; official constructors build inputs, no payload JSON parser.
mod config;
pub(crate) mod content;
mod json;
mod notification;

use crate::api::studio::types::*;
pub(crate) use config::{protocol_config_value, protocol_list};
pub(crate) use content::{content, protocol_content};
use pl_studio_runtime::{self as p, acp_schema as s};
pub(crate) type R<T> = Result<T, BridgeAcpBusinessError>;

pub(super) fn unsupported(name: &str) -> BridgeAcpBusinessError {
    BridgeAcpBusinessError::Unsupported {
        type_name: name.to_owned(),
    }
}
pub(super) fn many<T, U>(values: Vec<T>, f: impl FnMut(T) -> R<U>) -> R<Vec<U>> {
    values.into_iter().map(f).collect()
}
pub(super) fn path(value: std::path::PathBuf) -> R<String> {
    value
        .into_os_string()
        .into_string()
        .map_err(|_| unsupported("non-Unicode ACP path"))
}
impl From<BridgeAcpSessionTarget> for p::AcpSessionTarget {
    fn from(v: BridgeAcpSessionTarget) -> Self {
        Self {
            session_id: v.session_id,
            agent_id: v.agent_id,
            thread_id: v.thread_id,
            instance: v.instance,
        }
    }
}
impl From<p::AcpSessionTarget> for BridgeAcpSessionTarget {
    fn from(v: p::AcpSessionTarget) -> Self {
        Self {
            session_id: v.session_id,
            agent_id: v.agent_id,
            thread_id: v.thread_id,
            instance: v.instance,
        }
    }
}
impl From<BridgeAcpRunId> for p::AcpRunId {
    fn from(v: BridgeAcpRunId) -> Self {
        Self {
            instance: v.instance,
            sequence: v.sequence,
        }
    }
}
impl From<p::AcpRunId> for BridgeAcpRunId {
    fn from(v: p::AcpRunId) -> Self {
        Self {
            instance: v.instance,
            sequence: v.sequence,
        }
    }
}
impl From<BridgeAcpPermissionId> for p::AcpPermissionId {
    fn from(v: BridgeAcpPermissionId) -> Self {
        Self {
            instance: v.instance,
            sequence: v.sequence,
        }
    }
}
pub(crate) fn open_request(v: BridgeOpenAcpSessionRequest) -> R<p::OpenAcpSessionRequest> {
    let intent = match v.intent {
        BridgeAcpOpenIntent::New => p::AcpOpenIntent::New,
        BridgeAcpOpenIntent::Draft {
            workspace_mode,
            delegation_mode,
            delegation_preference,
            mode,
        } => p::AcpOpenIntent::Draft {
            workspace_mode: match workspace_mode {
                BridgeAcpWorkspaceMode::Local => p::ThreadWorkspaceMode::Local,
                BridgeAcpWorkspaceMode::Worktree => p::ThreadWorkspaceMode::Worktree,
            },
            delegation_mode: delegation_mode.map(Into::into),
            delegation_preference: delegation_preference.map(Into::into),
            mode: mode
                .map(p::mode::ThreadModeId::new)
                .transpose()
                .map_err(|error| {
                    BridgeAcpBusinessError::from(BridgeError::from(anyhow::anyhow!(error)))
                })?,
        },
        BridgeAcpOpenIntent::Load { session_id } => p::AcpOpenIntent::Load {
            session_id: session_id.value,
        },
        BridgeAcpOpenIntent::Resume { session_id } => p::AcpOpenIntent::Resume {
            session_id: session_id.value,
        },
        BridgeAcpOpenIntent::Recover { session_id } => p::AcpOpenIntent::Recover {
            session_id: session_id.value,
        },
    };
    Ok(p::OpenAcpSessionRequest {
        account_id: v.account_id,
        expected_connection_revision: v.expected_connection_revision,
        workspace_id: v.workspace_id,
        thread_id: v.thread_id,
        intent,
    })
}

pub(crate) fn workflow_state(v: p::AcpWorkflowStateSnapshot) -> BridgeAcpWorkflowStateSnapshot {
    BridgeAcpWorkflowStateSnapshot {
        mode_id: v.mode_id.map(|id| id.to_string()),
        mode_display_name: v.mode_display_name,
        run: v
            .run
            .map(crate::api::studio::convert::thread_stream::workflow_run),
        graph: v
            .graph
            .map(crate::api::studio::convert::thread_stream::workflow_runtime_graph_snapshot),
        plan: v
            .plan
            .map(crate::api::studio::convert::thread_stream::plan_runtime_snapshot),
        pending_interaction: v.pending_interaction.map(|interaction| match interaction {
            p::AcpPendingInteraction::Question { id, questions } => {
                BridgeAcpPendingInteraction::Question {
                    id,
                    questions: questions
                        .into_iter()
                        .map(crate::api::studio::convert::thread_stream::bridge_user_question)
                        .collect(),
                }
            }
            p::AcpPendingInteraction::PlanConfirmation { id } => {
                BridgeAcpPendingInteraction::PlanConfirmation { id }
            }
        }),
    }
}

pub(crate) fn protocol_host_interaction_answer(
    answer: BridgeAcpHostInteractionAnswer,
) -> p::AcpHostInteractionAnswer {
    match answer {
        BridgeAcpHostInteractionAnswer::Question { answers } => {
            p::AcpHostInteractionAnswer::Question {
                answers: answers
                    .into_iter()
                    .map(|(id, answers)| (id, p::UserInputAnswer { answers }))
                    .collect(),
            }
        }
        BridgeAcpHostInteractionAnswer::ApprovePlan => p::AcpHostInteractionAnswer::ApprovePlan,
        BridgeAcpHostInteractionAnswer::RevisePlan { feedback } => {
            p::AcpHostInteractionAnswer::RevisePlan { feedback }
        }
        BridgeAcpHostInteractionAnswer::Cancel => p::AcpHostInteractionAnswer::Cancel,
    }
}
pub(crate) fn failure(v: p::AcpBusinessFailure) -> R<BridgeAcpBusinessFailure> {
    Ok(BridgeAcpBusinessFailure {
        kind: match v.kind {
            p::AcpBusinessFailureKind::Busy => BridgeAcpBusinessFailureKind::Busy,
            p::AcpBusinessFailureKind::Stale => BridgeAcpBusinessFailureKind::Stale,
            p::AcpBusinessFailureKind::NotReady => BridgeAcpBusinessFailureKind::NotReady,
            p::AcpBusinessFailureKind::Closed => BridgeAcpBusinessFailureKind::Closed,
            p::AcpBusinessFailureKind::Unsupported => BridgeAcpBusinessFailureKind::Unsupported,
            p::AcpBusinessFailureKind::UnsupportedVersion => {
                BridgeAcpBusinessFailureKind::UnsupportedVersion
            }
            p::AcpBusinessFailureKind::ServerVersionMismatch => {
                BridgeAcpBusinessFailureKind::ServerVersionMismatch
            }
            p::AcpBusinessFailureKind::InvalidOption => BridgeAcpBusinessFailureKind::InvalidOption,
            p::AcpBusinessFailureKind::Rpc => BridgeAcpBusinessFailureKind::Rpc,
            p::AcpBusinessFailureKind::InstallRequired => {
                BridgeAcpBusinessFailureKind::InstallRequired
            }
            p::AcpBusinessFailureKind::InstallationInvalid => {
                BridgeAcpBusinessFailureKind::InstallationInvalid
            }
            p::AcpBusinessFailureKind::UnsupportedPlatform => {
                BridgeAcpBusinessFailureKind::UnsupportedPlatform
            }
            p::AcpBusinessFailureKind::MissingExecutable => {
                BridgeAcpBusinessFailureKind::MissingExecutable
            }
            p::AcpBusinessFailureKind::InvalidWorkingDirectory => {
                BridgeAcpBusinessFailureKind::InvalidWorkingDirectory
            }
            p::AcpBusinessFailureKind::InvalidDefinition => {
                BridgeAcpBusinessFailureKind::InvalidDefinition
            }
            p::AcpBusinessFailureKind::Io => BridgeAcpBusinessFailureKind::Io,
            p::AcpBusinessFailureKind::Cancelled => BridgeAcpBusinessFailureKind::Cancelled,
            p::AcpBusinessFailureKind::Preparation => BridgeAcpBusinessFailureKind::Preparation,
            p::AcpBusinessFailureKind::Publication => BridgeAcpBusinessFailureKind::Publication,
        },
        rpc_code: v.rpc_code,
        message: v.message,
        rpc_data: v.rpc_data.map(|v| json::json(*v)).transpose()?,
        auth_methods: v
            .auth_methods
            .into_iter()
            .map(super::acp::bridge_acp_auth_method)
            .collect(),
    })
}
pub(crate) fn business_error(v: p::AcpBusinessFailure) -> BridgeAcpBusinessError {
    match failure(v) {
        Ok(value) => BridgeAcpBusinessError::Business(Box::new(value)),
        Err(error) => error,
    }
}
pub(crate) fn runtime_error(v: anyhow::Error) -> BridgeAcpBusinessError {
    match v.downcast::<p::AcpBusinessFailure>() {
        Ok(value) => business_error(value),
        Err(value) => BridgeAcpBusinessError::Runtime(value.into()),
    }
}
fn gap(v: p::AcpObservationGap) -> BridgeAcpObservationGap {
    match v {
        p::AcpObservationGap::WindowExceeded => BridgeAcpObservationGap::WindowExceeded,
        p::AcpObservationGap::Disconnected => BridgeAcpObservationGap::Disconnected,
        p::AcpObservationGap::Encoding => BridgeAcpObservationGap::Encoding,
    }
}
fn prompt_response(v: s::PromptResponse) -> R<BridgeAcpPromptResponse> {
    Ok(BridgeAcpPromptResponse {
        stop_reason: match v.stop_reason {
            s::StopReason::EndTurn => BridgeAcpStopReason::EndTurn,
            s::StopReason::MaxTokens => BridgeAcpStopReason::MaxTokens,
            s::StopReason::MaxTurnRequests => BridgeAcpStopReason::MaxTurnRequests,
            s::StopReason::Refusal => BridgeAcpStopReason::Refusal,
            s::StopReason::Cancelled => BridgeAcpStopReason::Cancelled,
            _ => return Err(unsupported("StopReason")),
        },
        meta: json::opt_meta(v.meta)?,
    })
}
fn text_performance(v: p::AcpTextPerformance) -> BridgeAcpTextPerformance {
    BridgeAcpTextPerformance {
        estimated_output_tokens: v.estimated_output_tokens,
        response_millis: v.response_millis,
    }
}
pub(super) fn server_info(v: p::AcpServerInfoSnapshot) -> BridgeAcpServerInfoSnapshot {
    BridgeAcpServerInfoSnapshot {
        name: v.name,
        version: v.version,
        title: v.title,
    }
}
fn measured_throughput(v: p::AcpMeasuredThroughput) -> BridgeAcpMeasuredThroughput {
    BridgeAcpMeasuredThroughput {
        run: v.run.into(),
        output_tokens: v.output_tokens,
        response_millis: v.response_millis,
        calls: v.calls,
    }
}
fn info_snapshot(v: p::AcpSessionInfoSnapshot) -> BridgeAcpSessionInfoSnapshot {
    BridgeAcpSessionInfoSnapshot {
        usage: v.usage.map(|u| BridgeAcpUsageSnapshot {
            used: u.used,
            size: u.size,
            updated_at: u.updated_at,
        }),
        cost: v.cost.map(|c| BridgeAcpCostSnapshot {
            amount: c.amount,
            currency: c.currency,
            updated_at: c.updated_at,
        }),
        text_performance: v
            .text_performance
            .map(|p| BridgeAcpTextPerformanceSnapshot {
                estimated_output_tokens: p.estimated_output_tokens,
                response_millis: p.response_millis,
                updated_at: p.updated_at,
            }),
        text_performance_run: v.text_performance_run.map(Into::into),
        measured_throughput: v.measured_throughput.map(measured_throughput),
        last_stop_reason: v.last_stop_reason,
        server_info: v.server_info.map(server_info),
        active_config: v
            .active_config
            .into_iter()
            .map(|item| BridgeAcpConfigItemSnapshot {
                id: item.id,
                name: item.name,
                category: item.category,
                value_id: item.value_id,
                value_label: item.value_label,
            })
            .collect(),
        completed_turns: v.completed_turns,
        updated_at: v.updated_at,
    }
}
fn completed(v: p::AcpCompletedRun) -> R<BridgeAcpCompletedRun> {
    Ok(BridgeAcpCompletedRun {
        run: v.run.into(),
        completion_sequence: v.completion_sequence,
        result: match v.result {
            Ok(v) => BridgeAcpPromptResult::Succeeded {
                response: prompt_response(v)?,
            },
            Err(v) => BridgeAcpPromptResult::Failed {
                failure: failure(v)?,
            },
        },
        summary: v.summary,
        truncated: v.truncated,
        text_performance: v.text_performance.map(text_performance),
    })
}
pub(crate) fn list(v: s::ListSessionsResponse) -> R<BridgeAcpListResponse> {
    Ok(BridgeAcpListResponse {
        sessions: many(v.sessions, |v| {
            Ok(BridgeAcpSessionInfo {
                session_id: BridgeAcpRemoteSessionId {
                    value: v.session_id.to_string(),
                },
                cwd: path(v.cwd)?,
                additional_directories: many(v.additional_directories, path)?,
                title: v.title,
                updated_at: v.updated_at,
                meta: json::opt_meta(v.meta)?,
            })
        })?,
        next_cursor: v.next_cursor,
        meta: json::opt_meta(v.meta)?,
    })
}
pub(crate) fn snapshot(v: p::AcpBusinessSnapshot) -> R<BridgeAcpBusinessSnapshot> {
    Ok(BridgeAcpBusinessSnapshot {
        target: v.target.into(),
        acp_session_id: v
            .acp_session_id
            .map(|value| BridgeAcpRemoteSessionId { value }),
        ready: v.ready,
        closing: v.closing,
        config_pending: v.config_pending,
        config_options: v
            .config_options
            .map(|v| many(v, config::config))
            .transpose()?,
        modes: v.modes.map(config::modes).transpose()?,
        active_run: v.active_run.map(Into::into),
        last_completed: v.last_completed.map(completed).transpose()?,
        observation_gap: v.observation_gap.map(gap),
        auth_methods: v
            .auth_methods
            .into_iter()
            .map(super::acp::bridge_acp_auth_method)
            .collect(),
        info_snapshot: v.info_snapshot.map(info_snapshot),
        workflow_state: v.workflow_state.map(workflow_state),
        active_skills: v.active_skills,
    })
}
pub(crate) fn close(v: p::AcpBusinessClose) -> R<BridgeAcpBusinessClose> {
    Ok(BridgeAcpBusinessClose {
        local_complete: v.local_complete,
        sdk_finished: v.sdk_finished,
        cleanup_timed_out: v.cleanup_timed_out,
        remote_close_error: v.remote_close_error.map(failure).transpose()?,
        sdk_error: v.sdk_error.map(failure).transpose()?,
        driver_error: v.driver_error,
        unfinished_prompt: v.unfinished_prompt.map(Into::into),
        unfinished_controls: v.unfinished_controls,
        last_completed: v.last_completed.map(completed).transpose()?,
        owner_failures: v
            .owner_failures
            .into_iter()
            .map(|v| BridgeAcpMemberCloseFailure {
                thread_id: v.thread_id,
                message: v.message,
            })
            .collect(),
    })
}
fn entry_change(change: p::AcpEntryChange) -> R<BridgeAcpEntryChange> {
    Ok(match change {
        p::AcpEntryChange::Message {
            index,
            part,
            kind,
            operation_id,
            chunks,
        } => BridgeAcpEntryChange::Message {
            index,
            part,
            kind: match kind {
                p::AcpEntryKind::User => BridgeAcpEntryKind::User,
                p::AcpEntryKind::Text => BridgeAcpEntryKind::Text,
                p::AcpEntryKind::Thought => BridgeAcpEntryKind::Thought,
            },
            operation_id,
            chunks: many(chunks, notification::chunk)?,
        },
        p::AcpEntryChange::Tool { index, call } => BridgeAcpEntryChange::Tool {
            index,
            call: notification::tool_call(call)?,
        },
        p::AcpEntryChange::Other { index, update } => BridgeAcpEntryChange::Other {
            index,
            update: notification::update(update)?,
        },
    })
}

pub(crate) fn frame(v: p::AcpSessionFrame) -> R<BridgeAcpSessionFrame> {
    Ok(match v {
        p::AcpSessionFrame::Accepted {
            target,
            has_observation,
            history_incomplete,
            active_run,
            info_snapshot: info,
            workflow_state: ws,
            active_skills,
        } => BridgeAcpSessionFrame::Accepted {
            target: target.into(),
            has_observation,
            history_incomplete,
            active_run: active_run.map(Into::into),
            info_snapshot: info.map(|v| Box::new(info_snapshot(*v))),
            workflow_state: ws.map(|v| Box::new(workflow_state(*v))),
            active_skills,
        },
        p::AcpSessionFrame::Settled { result } => BridgeAcpSessionFrame::Settled {
            result: match result {
                Ok(()) => BridgeAcpSettlement::Succeeded,
                Err(v) => BridgeAcpSettlement::Failed {
                    failure: failure(v)?,
                },
            },
        },
        p::AcpSessionFrame::Event { event } => BridgeAcpSessionFrame::Event {
            event: Box::new(match *event {
                p::AcpSessionEvent::Initialized {
                    capabilities: v,
                    server_info: info,
                } => BridgeAcpSessionEvent::Initialized {
                    capabilities: BridgeAcpAgentCapabilities {
                        image: v.prompt_capabilities.image,
                        audio: v.prompt_capabilities.audio,
                        embedded_context: v.prompt_capabilities.embedded_context,
                        load_session: v.load_session,
                        list_sessions: v.session_capabilities.list.is_some(),
                        resume_session: v.session_capabilities.resume.is_some(),
                        close_session: v.session_capabilities.close.is_some(),
                        mcp_http: v.mcp_capabilities.http,
                        mcp_sse: v.mcp_capabilities.sse,
                        meta: json::opt_meta(v.meta)?,
                    },
                    server_info: info.map(server_info),
                },
                p::AcpSessionEvent::Update {
                    update,
                    text_performance: performance,
                    text_performance_run,
                } => BridgeAcpSessionEvent::Update {
                    update: notification::notification(update)?,
                    text_performance: performance.map(text_performance),
                    text_performance_run: text_performance_run.map(Into::into),
                },
                p::AcpSessionEvent::EntryPage { changes } => BridgeAcpSessionEvent::EntryPage {
                    changes: many(changes, entry_change)?,
                },
                p::AcpSessionEvent::TextPerformance { performance, run } => {
                    BridgeAcpSessionEvent::TextPerformance {
                        performance: text_performance(performance),
                        run: run.into(),
                    }
                }
                p::AcpSessionEvent::Ready { response: v } => BridgeAcpSessionEvent::Ready {
                    response: BridgeAcpNewSessionResponse {
                        session_id: BridgeAcpRemoteSessionId {
                            value: v.session_id.to_string(),
                        },
                        modes: v.modes.map(config::modes).transpose()?,
                        config_options: v
                            .config_options
                            .map(|v| many(v, config::config))
                            .transpose()?,
                        meta: json::opt_meta(v.meta)?,
                    },
                },
                p::AcpSessionEvent::Failed { error } => BridgeAcpSessionEvent::Failed {
                    failure: failure(error)?,
                },
                p::AcpSessionEvent::Permission { id, request } => {
                    BridgeAcpSessionEvent::Permission {
                        id: BridgeAcpPermissionId {
                            instance: id.instance,
                            sequence: id.sequence,
                        },
                        request: notification::permission(request)?,
                    }
                }
                p::AcpSessionEvent::Configured { response } => BridgeAcpSessionEvent::Configured {
                    config_options: many(response.config_options, config::config)?,
                    meta: json::opt_meta(response.meta)?,
                },
                p::AcpSessionEvent::ModeSet { mode_id } => BridgeAcpSessionEvent::ModeSet {
                    mode_id: BridgeAcpModeId {
                        value: mode_id.to_string(),
                    },
                },
                p::AcpSessionEvent::Completed { completed: v } => {
                    BridgeAcpSessionEvent::Completed {
                        completed: completed(v)?,
                    }
                }
                p::AcpSessionEvent::MeasuredThroughputUpdated { throughput } => {
                    BridgeAcpSessionEvent::MeasuredThroughputUpdated {
                        throughput: measured_throughput(throughput),
                    }
                }
                p::AcpSessionEvent::WorkflowStateUpdated { state } => {
                    BridgeAcpSessionEvent::WorkflowStateUpdated {
                        state: Box::new(workflow_state(*state)),
                    }
                }
                p::AcpSessionEvent::ActiveSkillsUpdated { active_skills } => {
                    BridgeAcpSessionEvent::ActiveSkillsUpdated { active_skills }
                }
                p::AcpSessionEvent::Gap { gap: v } => BridgeAcpSessionEvent::Gap { gap: gap(v) },
                p::AcpSessionEvent::HostPromptStarted { run: v } => {
                    BridgeAcpSessionEvent::HostPromptStarted { run: v.into() }
                }
            }),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialized_capabilities_map_actual_optional_session_support() {
        for supported in [false, true] {
            let capabilities = s::AgentCapabilities::new()
                .load_session(supported)
                .prompt_capabilities(
                    s::PromptCapabilities::new()
                        .image(supported)
                        .audio(!supported)
                        .embedded_context(supported),
                )
                .mcp_capabilities(s::McpCapabilities::new().http(supported).sse(!supported))
                .session_capabilities(if supported {
                    s::SessionCapabilities::new()
                        .list(s::SessionListCapabilities::new())
                        .resume(s::SessionResumeCapabilities::new())
                        .close(s::SessionCloseCapabilities::new())
                } else {
                    s::SessionCapabilities::new()
                });
            let mapped = frame(p::AcpSessionFrame::Event {
                event: Box::new(p::AcpSessionEvent::Initialized {
                    capabilities: Box::new(capabilities),
                    server_info: None,
                }),
            })
            .unwrap();
            let BridgeAcpSessionFrame::Event { event } = mapped else {
                panic!("{mapped:?}");
            };
            let BridgeAcpSessionEvent::Initialized { capabilities, .. } = *event else {
                panic!("{event:?}");
            };
            assert_eq!(capabilities.image, supported);
            assert_eq!(capabilities.audio, !supported);
            assert_eq!(capabilities.embedded_context, supported);
            assert_eq!(capabilities.load_session, supported);
            assert_eq!(capabilities.list_sessions, supported);
            assert_eq!(capabilities.resume_session, supported);
            assert_eq!(capabilities.close_session, supported);
            assert_eq!(capabilities.mcp_http, supported);
            assert_eq!(capabilities.mcp_sse, !supported);
        }
    }

    fn target() -> p::AcpSessionTarget {
        p::AcpSessionTarget {
            session_id: "product-session".into(),
            agent_id: "product-agent".into(),
            thread_id: "product-thread".into(),
            instance: 41,
        }
    }
    fn rpc_failure() -> p::AcpBusinessFailure {
        p::AcpBusinessFailure {
            kind: p::AcpBusinessFailureKind::Rpc,
            rpc_code: Some(-32000),
            message: "authentication required".into(),
            rpc_data: Some(Box::new(
                serde_json::json!({ "nested": [null, true, {"scope":"peer"}], "integer": u64::MAX }),
            )),
            auth_methods: vec![p::AcpAuthMethod {
                id: "actual-login".into(),
                name: "Peer login".into(),
                description: Some("Actual description".into()),
                kind: p::AcpAuthMethodKind::Agent,
            }],
        }
    }

    #[test]
    fn all_business_failure_kinds_preserve_classification_and_original_fields() {
        use BridgeAcpBusinessFailureKind as B;
        use p::AcpBusinessFailureKind as P;

        for (kind, expected) in [
            (P::Busy, B::Busy),
            (P::Stale, B::Stale),
            (P::NotReady, B::NotReady),
            (P::Closed, B::Closed),
            (P::Unsupported, B::Unsupported),
            (P::UnsupportedVersion, B::UnsupportedVersion),
            (P::ServerVersionMismatch, B::ServerVersionMismatch),
            (P::InvalidOption, B::InvalidOption),
            (P::Rpc, B::Rpc),
            (P::InstallRequired, B::InstallRequired),
            (P::InstallationInvalid, B::InstallationInvalid),
            (P::UnsupportedPlatform, B::UnsupportedPlatform),
            (P::MissingExecutable, B::MissingExecutable),
            (P::InvalidWorkingDirectory, B::InvalidWorkingDirectory),
            (P::InvalidDefinition, B::InvalidDefinition),
            (P::Io, B::Io),
            (P::Cancelled, B::Cancelled),
            (P::Preparation, B::Preparation),
            (P::Publication, B::Publication),
        ] {
            let mut original = rpc_failure();
            original.kind = kind;
            let mapped = failure(original.clone()).unwrap();
            assert_eq!(mapped.kind, expected);
            assert_eq!(mapped.message, original.message);
            assert_eq!(mapped.rpc_code, original.rpc_code);
            assert_eq!(
                json::protocol_json(mapped.rpc_data.unwrap()).unwrap(),
                *original.rpc_data.unwrap()
            );
            assert_eq!(mapped.auth_methods.len(), 1);
            assert_eq!(mapped.auth_methods[0].id, original.auth_methods[0].id);
        }
    }

    #[test]
    fn content_variants_use_official_constructors_and_round_trip_all_fields() {
        let meta = serde_json::from_value(
            serde_json::json!({"nested":[null,{"x":true}],"integer":u64::MAX}),
        )
        .unwrap();
        let mut text = s::TextContent::new("literal text");
        text.meta = Some(meta);
        text.annotations = Some(
            s::Annotations::new()
                .audience(vec![s::Role::User, s::Role::Assistant])
                .priority(0.5)
                .last_modified("2026-06-01"),
        );
        let mut image = s::ImageContent::new("base64", "image/png");
        image.uri = Some("https://example.invalid/image".into());
        let mut link = s::ResourceLink::new("name", "file:///source");
        link.description = Some("description".into());
        link.title = Some("title".into());
        link.size = Some(17);
        link.mime_type = Some("text/plain".into());
        let inputs = vec![
            s::ContentBlock::Text(text),
            s::ContentBlock::Image(image),
            s::ContentBlock::Audio(s::AudioContent::new("audio-base64", "audio/wav")),
            s::ContentBlock::ResourceLink(link),
            s::ContentBlock::Resource(s::EmbeddedResource::new(
                s::EmbeddedResourceResource::TextResourceContents(
                    s::TextResourceContents::new("source text", "file:///text")
                        .mime_type("text/plain"),
                ),
            )),
            s::ContentBlock::Resource(s::EmbeddedResource::new(
                s::EmbeddedResourceResource::BlobResourceContents(
                    s::BlobResourceContents::new("blob-base64", "file:///blob")
                        .mime_type("application/octet-stream"),
                ),
            )),
        ];
        for input in inputs {
            let mapped = content(input.clone()).unwrap();
            assert_eq!(protocol_content(mapped).unwrap(), input);
        }
    }

    #[test]
    fn structured_extension_json_keeps_integer_limits_and_rejects_nonfinite_input() {
        let input = serde_json::json!({"a":[null,true,false,-9,1.5],"large":u64::MAX,"small":i64::MIN,"text":" literal "});
        let mapped = json::json(input.clone()).unwrap();
        assert_eq!(json::protocol_json(mapped).unwrap(), input);
        assert!(matches!(
            json::protocol_json(BridgeAcpJsonValue::Number {
                value: BridgeAcpJsonNumber::Float { value: f64::NAN },
            }),
            Err(BridgeAcpBusinessError::Runtime(_))
        ));
    }

    #[test]
    fn config_keeps_group_order_metadata_boolean_type_and_absent_vs_empty() {
        let first = s::SessionConfigSelectOption::new("one", "One");
        let mut second = s::SessionConfigSelectOption::new("two", "Two");
        second.description = Some("Second description".into());
        let group = s::SessionConfigSelectGroup::new("group-id", "Group name", vec![first, second]);
        let mut select = s::SessionConfigOption::new(
            "config-id",
            "Model",
            s::SessionConfigKind::Select(s::SessionConfigSelect::new(
                "two",
                s::SessionConfigSelectOptions::Grouped(vec![group]),
            )),
        );
        select.description = Some("Config description".into());
        select.category = Some(s::SessionConfigOptionCategory::Model);
        select.meta = Some(
            serde_json::from_value(serde_json::json!({"order":7,"custom":{"allowed":true}}))
                .unwrap(),
        );
        let boolean = s::SessionConfigOption::new(
            "boolean-id",
            "Review",
            s::SessionConfigKind::Boolean(s::SessionConfigBoolean::new(false)),
        );
        let mut source = p::AcpBusinessSnapshot {
            target: target(),
            acp_session_id: Some("peer-session".into()),
            ready: true,
            closing: false,
            config_pending: true,
            config_options: Some(vec![select, boolean]),
            modes: None,
            active_run: Some(p::AcpRunId {
                instance: 9,
                sequence: 2,
            }),
            last_completed: None,
            observation_gap: None,
            auth_methods: vec![],
            info_snapshot: None,
            workflow_state: None,
            active_skills: vec![],
        };
        let mapped = snapshot(source.clone()).unwrap();
        assert_eq!(mapped.target.instance, 41);
        assert_eq!(mapped.active_run.unwrap().instance, 9);
        let configs = mapped.config_options.unwrap();
        assert_eq!(configs[0].id.value, "config-id");
        assert_eq!(
            configs[0].description.as_deref(),
            Some("Config description")
        );
        assert_eq!(configs[0].category, Some(BridgeAcpConfigCategory::Model));
        assert_eq!(
            json::protocol_meta(configs[0].meta.clone().unwrap()).unwrap(),
            source.config_options.as_ref().unwrap()[0]
                .meta
                .clone()
                .unwrap()
        );
        let BridgeAcpConfigKind::Select {
            current_value,
            options: BridgeAcpSelectOptions::Grouped { groups },
        } = &configs[0].kind
        else {
            panic!("lost grouped select");
        };
        assert_eq!(current_value.value, "two");
        assert_eq!(groups[0].group, "group-id");
        assert_eq!(groups[0].options[0].value.value, "one");
        assert_eq!(
            groups[0].options[1].description.as_deref(),
            Some("Second description")
        );
        assert_eq!(
            configs[1].kind,
            BridgeAcpConfigKind::Boolean {
                current_value: false
            }
        );
        assert_eq!(
            serde_json::to_value(protocol_config_value(BridgeAcpConfigValue::Boolean {
                value: false
            }))
            .unwrap(),
            serde_json::json!({"type":"boolean","value":false})
        );
        assert_eq!(
            protocol_config_value(BridgeAcpConfigValue::ValueId {
                value: BridgeAcpConfigValueId {
                    value: "two".into()
                }
            }),
            s::SessionConfigOptionValue::value_id("two")
        );
        source.config_options = Some(vec![]);
        assert_eq!(
            snapshot(source.clone()).unwrap().config_options,
            Some(vec![])
        );
        source.config_options = None;
        assert_eq!(snapshot(source).unwrap().config_options, None);
    }

    #[test]
    fn permission_and_tool_updates_keep_identity_and_optional_fields() {
        let mut fields = s::ToolCallUpdateFields::new();
        fields.content = Some(vec![]);
        fields.raw_input = Some(serde_json::Value::Null);
        let request = s::RequestPermissionRequest::new(
            "peer-session",
            s::ToolCallUpdate::new("tool-id", fields),
            vec![s::PermissionOption::new(
                "permission-option",
                "Allow once",
                s::PermissionOptionKind::AllowOnce,
            )],
        );
        let mapped = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::Permission {
                id: p::AcpPermissionId {
                    instance: 9,
                    sequence: 12,
                },
                request,
            }),
        })
        .unwrap();
        let BridgeAcpSessionFrame::Event { event } = mapped else {
            panic!("wrong frame");
        };
        let BridgeAcpSessionEvent::Permission { id, request } = *event else {
            panic!("wrong frame");
        };
        assert_eq!(id.instance, 9);
        assert_eq!(id.sequence, 12);
        assert_eq!(request.session_id.value, "peer-session");
        assert_eq!(request.options[0].option_id.value, "permission-option");
        assert_eq!(request.options[0].kind, BridgeAcpPermissionKind::AllowOnce);
        assert_eq!(request.tool_call.content, Some(vec![]));
        assert_eq!(request.tool_call.locations, None);
        assert_eq!(request.tool_call.raw_input, Some(BridgeAcpJsonValue::Null));
        assert_eq!(request.tool_call.raw_output, None);
    }

    #[test]
    fn official_update_three_state_fields_are_not_collapsed() {
        let input: s::SessionNotification = serde_json::from_value(serde_json::json!({
            "sessionId":"peer-session","update":{"sessionUpdate":"session_info_update","title":null}
        }))
        .unwrap();
        let mapped = notification::notification(input).unwrap();
        let BridgeAcpSessionUpdate::SessionInfo {
            title, updated_at, ..
        } = mapped.update
        else {
            panic!("wrong update");
        };
        assert_eq!(title, BridgeAcpStringField::Null);
        assert_eq!(updated_at, BridgeAcpStringField::Undefined);
        let input: s::SessionNotification = serde_json::from_value(serde_json::json!({
        "sessionId":"peer-session","update":{"sessionUpdate":"session_info_update","title":"New title","updatedAt":null}
    })).unwrap();
        let BridgeAcpSessionUpdate::SessionInfo {
            title, updated_at, ..
        } = notification::notification(input).unwrap().update
        else {
            panic!("wrong update");
        };
        assert_eq!(
            title,
            BridgeAcpStringField::Value {
                value: "New title".into()
            }
        );
        assert_eq!(updated_at, BridgeAcpStringField::Null);
    }

    #[test]
    fn entry_page_keeps_positions_payloads_and_live_update_measurement() {
        let first: s::SessionNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "peer-session",
            "update": {
                "sessionUpdate": "user_message_chunk",
                "_meta": {"source": "history"},
                "messageId": "question-message",
                "content": {"type": "text", "text": "question"}
            }
        }))
        .unwrap();
        let second: s::SessionNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "peer-session",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "answer"}
            }
        }))
        .unwrap();
        let s::SessionUpdate::UserMessageChunk(first) = first.update else {
            panic!("user chunk");
        };
        let s::SessionUpdate::AgentMessageChunk(answer) = second.update.clone() else {
            panic!("answer chunk");
        };
        let call: s::ToolCall = serde_json::from_value(serde_json::json!({
            "toolCallId": "tool-one", "title": "Read", "name": "read_file",
            "kind": "read", "status": "completed", "content": [], "locations": [],
            "rawInput": {"path": "file"}, "_meta": {"full": true}
        }))
        .unwrap();
        let other: s::SessionUpdate = serde_json::from_value(serde_json::json!({
            "sessionUpdate": "notice", "severity": "warning", "title": "Updated",
            "description": "details", "_meta": {"source": "peer"}
        }))
        .unwrap();
        let mapped = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::EntryPage {
                changes: vec![
                    p::AcpEntryChange::Message {
                        index: u64::MAX,
                        part: 4,
                        kind: p::AcpEntryKind::User,
                        operation_id: Some("composer-operation".into()),
                        chunks: vec![first],
                    },
                    p::AcpEntryChange::Message {
                        index: 1,
                        part: 0,
                        kind: p::AcpEntryKind::Text,
                        operation_id: None,
                        chunks: vec![answer.clone()],
                    },
                    p::AcpEntryChange::Message {
                        index: 1,
                        part: 1,
                        kind: p::AcpEntryKind::Thought,
                        operation_id: None,
                        chunks: vec![answer],
                    },
                    p::AcpEntryChange::Tool { index: 2, call },
                    p::AcpEntryChange::Other {
                        index: 3,
                        update: other,
                    },
                ],
            }),
        })
        .unwrap();
        let BridgeAcpSessionFrame::Event { event } = mapped else {
            panic!("expected Event");
        };
        let BridgeAcpSessionEvent::EntryPage { changes } = *event else {
            panic!("expected entry page");
        };
        assert_eq!(changes.len(), 5);
        let BridgeAcpEntryChange::Message {
            index,
            part,
            kind,
            operation_id,
            chunks,
        } = &changes[0]
        else {
            panic!("first message");
        };
        assert_eq!(
            (*index, *part, *kind),
            (u64::MAX, 4, BridgeAcpEntryKind::User)
        );
        assert_eq!(operation_id.as_deref(), Some("composer-operation"));
        assert_eq!(chunks[0].message_id.as_deref(), Some("question-message"));
        assert!(chunks[0].meta.is_some());
        assert!(
            matches!(&chunks[0].content, BridgeAcpContentBlock::Text { text, .. } if text == "question")
        );
        assert!(matches!(
            &changes[1],
            BridgeAcpEntryChange::Message {
                index: 1,
                part: 0,
                kind: BridgeAcpEntryKind::Text,
                ..
            }
        ));
        assert!(matches!(
            &changes[2],
            BridgeAcpEntryChange::Message {
                index: 1,
                part: 1,
                kind: BridgeAcpEntryKind::Thought,
                ..
            }
        ));
        assert!(
            matches!(&changes[3], BridgeAcpEntryChange::Tool { index: 2, call }
            if call.tool_call_id == "tool-one" && call.name.as_deref() == Some("read_file")
                && call.status == BridgeAcpToolStatus::Completed && call.raw_input.is_some() && call.meta.is_some())
        );
        assert!(
            matches!(&changes[4], BridgeAcpEntryChange::Other { index: 3, update: BridgeAcpSessionUpdate::Notice { title: value, .. } } if value == "Updated")
        );

        let mapped = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::Update {
                update: serde_json::from_value(serde_json::json!({
                    "sessionId": "peer-session", "update": {
                        "sessionUpdate": "session_info_update", "title": "Control"
                    }
                }))
                .unwrap(),
                text_performance: Some(p::AcpTextPerformance {
                    estimated_output_tokens: 7,
                    response_millis: 123,
                }),
                text_performance_run: Some(p::AcpRunId {
                    instance: 9,
                    sequence: 2,
                }),
            }),
        })
        .unwrap();
        let BridgeAcpSessionFrame::Event { event } = mapped else {
            panic!("expected Event");
        };
        let BridgeAcpSessionEvent::Update {
            update,
            text_performance: Some(performance),
            text_performance_run: Some(run),
        } = *event
        else {
            panic!("expected measured live update");
        };
        assert_eq!(update.session_id.value, "peer-session");
        assert_eq!(performance.estimated_output_tokens, 7);
        assert_eq!(performance.response_millis, 123);
        assert_eq!((run.instance, run.sequence), (9, 2));
        let mapped = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::TextPerformance {
                performance: p::AcpTextPerformance {
                    estimated_output_tokens: 11,
                    response_millis: 456,
                },
                run: p::AcpRunId {
                    instance: 9,
                    sequence: 2,
                },
            }),
        })
        .unwrap();
        assert!(matches!(mapped, BridgeAcpSessionFrame::Event { event }
            if matches!(&*event, BridgeAcpSessionEvent::TextPerformance { performance, run }
                if performance.estimated_output_tokens == 11 && performance.response_millis == 456
                    && run.instance == 9 && run.sequence == 2)));
    }

    #[test]
    fn available_command_unstructured_payload_keeps_hint_metadata_and_absence() {
        let input_meta: s::Meta = serde_json::from_value(serde_json::json!({
            "nested": [null, true, {"order": 7}]
        }))
        .unwrap();
        let mut input = s::UnstructuredCommandInput::new(" literal argument hint ");
        input.meta = Some(input_meta.clone());
        let mut with_input = s::AvailableCommand::new("actual-command", "Actual description");
        with_input.input = Some(s::AvailableCommandInput::Unstructured(input));
        let without_input = s::AvailableCommand::new("no-input", "No arguments");
        let source = s::SessionNotification::new(
            "peer-session",
            s::SessionUpdate::AvailableCommandsUpdate(s::AvailableCommandsUpdate::new(vec![
                with_input,
                without_input,
            ])),
        );
        let mapped = notification::notification(source).unwrap();
        let BridgeAcpSessionUpdate::AvailableCommands { commands, .. } = mapped.update else {
            panic!("wrong update");
        };
        assert_eq!(commands[0].name, "actual-command");
        assert_eq!(commands[0].description, "Actual description");
        let input = commands[0].input.as_ref().unwrap();
        assert_eq!(input.hint, " literal argument hint ");
        assert_eq!(
            json::protocol_meta(input.meta.clone().unwrap()).unwrap(),
            input_meta
        );
        assert_eq!(commands[1].name, "no-input");
        assert!(commands[1].input.is_none());
    }

    #[test]
    fn tool_notification_keeps_all_content_locations_and_raw_extension_values() {
        let source: s::SessionNotification = serde_json::from_value(serde_json::json!({
        "sessionId":"peer-session",
        "_meta":{"notification":"meta"},
        "update":{
            "sessionUpdate":"tool_call","toolCallId":"tool-id","title":"Execute",
            "name":"actual-tool","kind":"execute","status":"in_progress",
            "content":[
                {"type":"content","content":{"type":"text","text":"actual output"},"_meta":{"order":1}},
                {"type":"diff","path":"/file path","oldText":null,"newText":"new text"},
                {"type":"terminal","terminalId":"terminal-id"}
            ],
            "locations":[{"path":"/file path","line":7,"_meta":{"location":true}}],
            "rawInput":{"nested":[null,true,3]},
            "rawOutput":{"result":"actual-result"},
            "_meta":{"tool":"meta"}
        }
    })).unwrap();
        let mapped = notification::notification(source.clone()).unwrap();
        assert_eq!(mapped.session_id.value, "peer-session");
        assert_eq!(
            json::protocol_meta(mapped.meta.unwrap()).unwrap(),
            source.meta.unwrap()
        );
        let BridgeAcpSessionUpdate::ToolCall { call } = mapped.update else {
            panic!("wrong update");
        };
        assert_eq!(call.tool_call_id, "tool-id");
        assert_eq!(call.title, "Execute");
        assert_eq!(call.name.as_deref(), Some("actual-tool"));
        assert_eq!(call.kind, BridgeAcpToolKind::Execute);
        assert_eq!(call.status, BridgeAcpToolStatus::InProgress);
        let BridgeAcpToolContent::Content { content, meta } = &call.content[0] else {
            panic!("lost content");
        };
        assert!(
            matches!(&**content, BridgeAcpContentBlock::Text { text, .. } if text == "actual output")
        );
        assert!(meta.is_some());
        assert!(
            matches!(&call.content[1], BridgeAcpToolContent::Diff { path, old_text: None, new_text, .. } if path == "/file path" && new_text == "new text")
        );
        assert!(
            matches!(&call.content[2], BridgeAcpToolContent::Terminal { terminal_id, .. } if terminal_id == "terminal-id")
        );
        assert_eq!(call.locations[0].line, Some(7));
        assert_eq!(call.locations[0].path, "/file path");
        assert!(call.locations[0].meta.is_some());
        assert_eq!(
            json::protocol_json(call.raw_input.unwrap()).unwrap(),
            serde_json::json!({"nested":[null,true,3]})
        );
        assert_eq!(
            json::protocol_json(call.raw_output.unwrap()).unwrap(),
            serde_json::json!({"result":"actual-result"})
        );
        assert!(call.meta.is_some());
    }

    #[test]
    fn ready_modes_and_list_preserve_peer_identity_metadata_and_order() {
        let response: s::NewSessionResponse = serde_json::from_value(serde_json::json!({
        "sessionId":"remote-id","configOptions":[],
        "modes":{
            "currentModeId":"second",
            "availableModes":[
                {"id":"first","name":"First"},
                {"id":"second","name":"Second","description":"actual description","_meta":{"rank":2}}
            ],"_meta":{"source":"peer"}
        },"_meta":{"ready":"meta"}
    })).unwrap();
        let mapped = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::Ready { response }),
        })
        .unwrap();
        let BridgeAcpSessionFrame::Event { event } = mapped else {
            panic!("wrong frame");
        };
        let BridgeAcpSessionEvent::Ready { response } = *event else {
            panic!("wrong event");
        };
        assert_eq!(response.session_id.value, "remote-id");
        assert_eq!(response.config_options, Some(vec![]));
        assert!(response.meta.is_some());
        let modes = response.modes.unwrap();
        assert_eq!(modes.current_mode_id.value, "second");
        assert_eq!(modes.available_modes[0].id.value, "first");
        assert_eq!(
            modes.available_modes[1].description.as_deref(),
            Some("actual description")
        );
        assert!(modes.available_modes[1].meta.is_some());
        assert!(modes.meta.is_some());
        let response: s::ListSessionsResponse = serde_json::from_value(serde_json::json!({
        "sessions":[{"sessionId":"remote-id","cwd":"/peer path","additionalDirectories":["/second path","/third"],
            "title":"actual title","updatedAt":"2026-06-01T00:00:00Z","_meta":{"item":true}}],
        "nextCursor":"actual-cursor","_meta":{"list":true}
    })).unwrap();
        let mapped = list(response).unwrap();
        assert_eq!(mapped.next_cursor.as_deref(), Some("actual-cursor"));
        assert!(mapped.meta.is_some());
        assert_eq!(mapped.sessions[0].session_id.value, "remote-id");
        assert_eq!(mapped.sessions[0].cwd, "/peer path");
        assert_eq!(
            mapped.sessions[0].additional_directories,
            vec!["/second path", "/third"]
        );
        assert_eq!(mapped.sessions[0].title.as_deref(), Some("actual title"));
        assert_eq!(
            mapped.sessions[0].updated_at.as_deref(),
            Some("2026-06-01T00:00:00Z")
        );
        assert!(mapped.sessions[0].meta.is_some());
    }

    #[test]
    fn failure_completion_and_partial_close_keep_original_business_facts() {
        let failure = rpc_failure();
        let mapped = super::failure(failure.clone()).unwrap();
        assert_eq!(mapped.rpc_code, Some(-32000));
        assert_eq!(mapped.auth_methods[0].id, "actual-login");
        assert_eq!(
            json::protocol_json(mapped.rpc_data.unwrap()).unwrap(),
            *failure.rpc_data.clone().unwrap()
        );
        let error = runtime_error(anyhow::Error::new(failure.clone()).context("original open"));
        assert!(matches!(error, BridgeAcpBusinessError::Business(v) if v.rpc_code == Some(-32000)));
        let source = p::AcpBusinessClose {
            local_complete: false,
            sdk_finished: true,
            cleanup_timed_out: true,
            remote_close_error: Some(failure.clone()),
            sdk_error: None,
            driver_error: None,
            unfinished_prompt: Some(p::AcpRunId {
                instance: 9,
                sequence: 12,
            }),
            unfinished_controls: true,
            last_completed: Some(p::AcpCompletedRun {
                run: p::AcpRunId {
                    instance: 9,
                    sequence: 11,
                },
                completion_sequence: 3,
                result: Err(failure),
                summary: "summary".into(),
                truncated: true,
                text_performance: None,
            }),
            owner_failures: vec![p::AcpMemberCloseFailure {
                thread_id: "child-id".into(),
                message: "cleanup pending".into(),
            }],
        };
        let mapped = close(source).unwrap();
        assert!(!mapped.local_complete);
        assert!(mapped.sdk_finished);
        assert!(mapped.cleanup_timed_out);
        assert_eq!(mapped.unfinished_prompt.unwrap().instance, 9);
        assert!(mapped.unfinished_controls);
        assert_eq!(mapped.owner_failures[0].thread_id, "child-id");
        let completed = mapped.last_completed.unwrap();
        assert_eq!(completed.run.sequence, 11);
        assert_eq!(completed.completion_sequence, 3);
        assert!(completed.truncated);
        assert!(
            matches!(completed.result, BridgeAcpPromptResult::Failed { failure } if failure.rpc_code == Some(-32000))
        );
    }

    #[test]
    fn list_and_open_inputs_preserve_literal_paths_remote_ids_and_extension_values() {
        let request: p::OpenAcpSessionRequest = open_request(BridgeOpenAcpSessionRequest {
            account_id: "account".into(),
            expected_connection_revision: 4,
            workspace_id: "workspace".into(),
            thread_id: Some("product-thread".into()),
            intent: BridgeAcpOpenIntent::Recover {
                session_id: BridgeAcpRemoteSessionId {
                    value: "remote-id".into(),
                },
            },
        })
        .unwrap();
        assert_eq!(request.thread_id.as_deref(), Some("product-thread"));
        assert_eq!(
            request.intent,
            p::AcpOpenIntent::Recover {
                session_id: "remote-id".into()
            }
        );
        let (mapped_target, request) = protocol_list(BridgeAcpListRequest {
            target: target().into(),
            cwd: Some("/a literal path".into()),
            cursor: Some("literal-cursor".into()),
            meta: None,
        })
        .unwrap();
        assert_eq!(mapped_target.instance, 41);
        assert_eq!(
            request.cwd.unwrap(),
            std::path::PathBuf::from("/a literal path")
        );
        assert_eq!(request.cursor.as_deref(), Some("literal-cursor"));
    }

    #[test]
    fn info_snapshot_and_initialized_server_info_round_trip_fields() {
        let snap = p::AcpSessionInfoSnapshot {
            usage: Some(p::AcpUsageSnapshot {
                used: 48_000,
                size: 200_000,
                updated_at: 1_700_000_010,
            }),
            cost: Some(p::AcpCostSnapshot {
                amount: 0.42,
                currency: "USD".into(),
                updated_at: 1_700_000_010,
            }),
            text_performance: Some(p::AcpTextPerformanceSnapshot {
                estimated_output_tokens: 40,
                response_millis: 1_000,
                updated_at: 1_700_000_012,
            }),
            text_performance_run: Some(p::AcpRunId {
                instance: 1,
                sequence: 3,
            }),
            measured_throughput: Some(p::AcpMeasuredThroughput {
                run: p::AcpRunId {
                    instance: 1,
                    sequence: 3,
                },
                output_tokens: 100,
                response_millis: 750,
                calls: 1,
            }),
            last_stop_reason: Some("endTurn".into()),
            server_info: Some(p::AcpServerInfoSnapshot {
                name: "claude-code".into(),
                version: "1.4.5".into(),
                title: Some("Claude Code".into()),
            }),
            active_config: vec![p::AcpConfigItemSnapshot {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                value_id: "sonnet".into(),
                value_label: "Claude Sonnet".into(),
            }],
            completed_turns: Some(3),
            updated_at: 1_700_000_012,
        };
        let accepted = frame(p::AcpSessionFrame::Accepted {
            target: target(),
            has_observation: false,
            history_incomplete: true,
            active_run: Some(p::AcpRunId {
                instance: 41,
                sequence: 5,
            }),
            info_snapshot: Some(Box::new(snap.clone())),
            workflow_state: None,
            active_skills: vec![],
        })
        .unwrap();
        let BridgeAcpSessionFrame::Accepted {
            has_observation: false,
            history_incomplete: true,
            active_run: Some(active_run),
            info_snapshot: Some(mapped),
            ..
        } = accepted
        else {
            panic!("expected Accepted with info_snapshot");
        };
        assert_eq!(active_run.sequence, 5);
        let mapped = *mapped;
        assert_eq!(mapped.usage.unwrap().used, 48_000);
        assert_eq!(mapped.cost.unwrap().currency, "USD");
        assert_eq!(mapped.text_performance.unwrap().estimated_output_tokens, 40);
        assert_eq!(mapped.text_performance_run.unwrap().sequence, 3);
        let throughput = mapped.measured_throughput.unwrap();
        assert_eq!(throughput.run.sequence, 3);
        assert_eq!(
            (
                throughput.output_tokens,
                throughput.response_millis,
                throughput.calls
            ),
            (100, 750, 1)
        );
        assert_eq!(mapped.last_stop_reason.as_deref(), Some("endTurn"));
        assert_eq!(mapped.server_info.unwrap().version, "1.4.5");
        assert_eq!(mapped.active_config[0].value_label, "Claude Sonnet");
        assert_eq!(mapped.completed_turns, Some(3));
        assert_eq!(mapped.updated_at, 1_700_000_012);

        let initialized = frame(p::AcpSessionFrame::Event {
            event: Box::new(p::AcpSessionEvent::Initialized {
                capabilities: Box::new(s::AgentCapabilities::default()),
                server_info: snap.server_info,
            }),
        })
        .unwrap();
        let BridgeAcpSessionFrame::Event { event } = initialized else {
            panic!("expected Event");
        };
        let BridgeAcpSessionEvent::Initialized {
            server_info: Some(info),
            ..
        } = *event
        else {
            panic!("expected Initialized server_info");
        };
        assert_eq!(info.title.as_deref(), Some("Claude Code"));
    }
}
