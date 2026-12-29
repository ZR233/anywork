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

pub(crate) fn draft_configuration(
    snapshot: p::AcpConfigSnapshot,
) -> R<crate::api::studio::session_draft::BridgeAcpDraftConfiguration> {
    Ok(
        crate::api::studio::session_draft::BridgeAcpDraftConfiguration {
            account_id: snapshot.account_id,
            connection_revision: snapshot.connection_revision,
            server_version: snapshot.server_version,
            fetched_at: snapshot.fetched_at,
            options: snapshot
                .config_options
                .map(|options| many(options, config::config))
                .transpose()?,
            modes: snapshot.modes.map(config::modes).transpose()?,
        },
    )
}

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
fn info_snapshot(v: p::AcpSessionInfoSnapshot) -> BridgeAcpSessionInfoSnapshot {
    BridgeAcpSessionInfoSnapshot {
        usage: v.usage.map(|u| BridgeAcpUsageSnapshot {
            used: u.used,
            size: u.size,
            updated_at: u.updated_at,
        }),
        cost: v.cost.map(|c| BridgeAcpCostSnapshot {
            amount: super::cost::acp_diagnostic_amount(c.amount),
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
        local_stop: v.local_stop.map(|reason| match reason {
            p::AcpLocalStop::User => BridgeAcpLocalStop::User,
            p::AcpLocalStop::Replacement => BridgeAcpLocalStop::Replacement,
            p::AcpLocalStop::Closing => BridgeAcpLocalStop::Closing,
        }),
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
impl From<p::AcpSessionActivity> for BridgeAcpSessionActivity {
    fn from(activity: p::AcpSessionActivity) -> Self {
        use p::AcpSessionActivity as Activity;
        match activity {
            Activity::Idle => Self::Idle,
            Activity::Running { run } => Self::Running { run: run.into() },
            Activity::WaitingInteraction {
                prompt_run,
                parked_run,
            } => Self::WaitingInteraction {
                prompt_run: prompt_run.map(Into::into),
                parked_run: parked_run.map(Into::into),
            },
            Activity::Parked { run } => Self::Parked { run: run.into() },
            Activity::Waking => Self::Waking,
            Activity::Stopping { run } => Self::Stopping { run: run.into() },
            Activity::Completed { stop_reason } => Self::Completed { stop_reason },
            Activity::Cancelled => Self::Cancelled,
            Activity::Failed { message } => Self::Failed { message },
        }
    }
}

pub(crate) fn snapshot(v: p::AcpBusinessSnapshot) -> R<BridgeAcpBusinessSnapshot> {
    Ok(BridgeAcpBusinessSnapshot {
        target: v.target.into(),
        activity: v.activity.into(),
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
        stopping_run: v.stopping_run.map(Into::into),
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
        p::AcpEntryChange::FinalText {
            index,
            part,
            completed_at_ms,
        } => BridgeAcpEntryChange::FinalText {
            index,
            part,
            completed_at_ms,
        },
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
            activity,
            history_incomplete,
            active_run,
            stopping_run,
            info_snapshot: info,
            workflow_state: ws,
            active_skills,
        } => BridgeAcpSessionFrame::Accepted {
            target: target.into(),
            has_observation,
            activity: activity.into(),
            history_incomplete,
            active_run: active_run.map(Into::into),
            stopping_run: stopping_run.map(Into::into),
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
                p::AcpSessionEvent::ActivityUpdated { activity } => {
                    BridgeAcpSessionEvent::ActivityUpdated {
                        activity: activity.into(),
                    }
                }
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
                p::AcpSessionEvent::Permission {
                    id,
                    request,
                    can_remember_for_session,
                } => BridgeAcpSessionEvent::Permission {
                    id: BridgeAcpPermissionId {
                        instance: id.instance,
                        sequence: id.sequence,
                    },
                    request: notification::permission(request)?,
                    can_remember_for_session,
                },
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
                p::AcpSessionEvent::WorkflowStateUpdated { state } => {
                    BridgeAcpSessionEvent::WorkflowStateUpdated {
                        state: Box::new(workflow_state(*state)),
                    }
                }
                p::AcpSessionEvent::HostToolsUpdated { calls } => {
                    BridgeAcpSessionEvent::HostToolsUpdated {
                        calls: calls
                            .into_iter()
                            .map(|call| BridgeAcpHostToolCall {
                                member: super::presentation::work_group_member(call.member),
                                task_id: call.task_id,
                                parent_call_id: call.parent_call_id,
                                display_id: call.display_id,
                                historical: call.historical,
                            })
                            .collect(),
                    }
                }
                p::AcpSessionEvent::ActiveSkillsUpdated { active_skills } => {
                    BridgeAcpSessionEvent::ActiveSkillsUpdated { active_skills }
                }
                p::AcpSessionEvent::Gap { gap: v } => BridgeAcpSessionEvent::Gap { gap: gap(v) },
                p::AcpSessionEvent::RunStopping { run, stopping } => {
                    BridgeAcpSessionEvent::RunStopping {
                        run: run.into(),
                        stopping,
                    }
                }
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
    fn runtime_error_preserves_downcast_acp_business_failure() {
        let failure = p::AcpBusinessFailure {
            kind: p::AcpBusinessFailureKind::Rpc,
            rpc_code: Some(-32000),
            message: "authentication required".into(),
            rpc_data: None,
            auth_methods: vec![],
        };
        let error = runtime_error(anyhow::Error::new(failure).context("original open"));
        assert!(matches!(error, BridgeAcpBusinessError::Business(v) if v.rpc_code == Some(-32000)));
    }
}
