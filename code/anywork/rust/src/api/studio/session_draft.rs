use pl_studio_runtime::{self as studio, acp_schema};
use std::sync::Arc;

use super::bridge_runtime::active_bridge;
use super::convert::acp::bridge_acp_auth_failure;
use super::convert::acp_business::{draft_configuration, failure, protocol_config_value};
use super::convert::{records::thread_from_record, thread_stream::bridge_thread};
use super::handlers::acp_business::composer_receipt;
use super::types::{
    BridgeAcpBusinessError, BridgeAcpBusinessFailure, BridgeAcpComposerReceipt, BridgeAcpConfigId,
    BridgeAcpConfigOption, BridgeAcpConfigValue, BridgeAcpConfigValueId, BridgeAcpModeId,
    BridgeAcpModeState, BridgeAcpSessionTarget, BridgeAcpWorkspaceMode,
    BridgeComposerAttachmentSource, BridgeDelegationMode, BridgeDelegationPreference, BridgeError,
    BridgeNewThreadModelRoute, BridgeSessionReference, BridgeThreadPreparationProgress,
    StartNewThreadResponse, SubmitPromptResponse,
};
use crate::frb_generated::StreamSink;

/// Display-only official API unit rates. They do not represent an ACP charge.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpReferenceRate {
    pub input: String,
    pub output: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpModelReference {
    pub model_id: String,
    pub quote: Option<BridgeAcpReferenceRate>,
    pub planner: Option<BridgeAcpReferenceRate>,
    pub executor: Option<BridgeAcpReferenceRate>,
}

fn project_acp_model_references(
    is_agy: bool,
    model_ids: &[String],
    at: i64,
) -> Vec<BridgeAcpModelReference> {
    if !is_agy {
        return Vec::new();
    }
    fn rate(value: pl_model::model::pricing::ModelPriceQuote) -> BridgeAcpReferenceRate {
        BridgeAcpReferenceRate {
            input: value.rates.input_per_mtok.to_string(),
            output: value.rates.output_per_mtok.to_string(),
            source: value.source,
        }
    }
    model_ids
        .iter()
        .filter_map(|id| {
            let reference = pl_model::external_pricing::agy_model_reference(id, at)?;
            Some(BridgeAcpModelReference {
                model_id: id.clone(),
                quote: reference.quote.map(rate),
                planner: reference.planner.map(rate),
                executor: reference.executor.map(rate),
            })
        })
        .collect()
}

/// Project only requested model choices for a currently identified ACP account.
/// Reads the existing account directory; it neither starts ACP nor mutates configuration.
pub async fn studio_acp_model_references(
    account_id: String,
    model_ids: Vec<String>,
) -> Result<Vec<BridgeAcpModelReference>, BridgeError> {
    let is_agy = active_bridge()
        .await?
        .studio
        .accounts()
        .is_agy_account(&account_id)?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    Ok(project_acp_model_references(is_agy, &model_ids, at))
}

#[cfg(test)]
mod acp_reference_tests {
    use super::*;

    #[test]
    fn projection_requires_eligible_account_and_exact_model() {
        let models = vec![
            "gemini-4-neon".to_owned(),
            "gemini-pro-orchestrator".to_owned(),
            "unknown".to_owned(),
        ];
        assert!(project_acp_model_references(false, &models, 1_798_243_200).is_empty());
        let references = project_acp_model_references(true, &models, 1_798_243_200);
        assert_eq!(references.len(), 2);
        assert_eq!(references[0].model_id, "gemini-4-neon");
        assert_eq!(
            references[0]
                .quote
                .as_ref()
                .unwrap()
                .input
                .parse::<f64>()
                .unwrap(),
            3.0
        );
        assert!(!references[0].quote.as_ref().unwrap().source.is_empty());
        assert!(references[1].quote.is_none());
        assert!(references[1].planner.is_some());
        assert!(references[1].executor.is_some());
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeSessionDraft {
    pub session_id: String,
    pub agent_id: String,
    pub thread_id: String,
    pub revision: u64,
    pub content: BridgeSessionDraftContent,
    pub attachments: Vec<BridgeDraftAttachment>,
    pub active_start: Option<BridgeDraftStartRequest>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeDraftAttachment {
    pub id: String,
    pub filename: String,
    pub byte_size: u64,
    pub media_type: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeSessionDraftContent {
    pub workspace_id: Option<String>,
    pub workspace_mode: BridgeAcpWorkspaceMode,
    /// `worktree` 会话的起始分支或引用；`local` 模式与切换项目后为空。
    pub worktree_base_ref: Option<String>,
    pub mode: String,
    pub delegation_mode: Option<BridgeDelegationMode>,
    pub delegation_preference: Option<BridgeDelegationPreference>,
    pub backend: BridgeDraftBackend,
    pub text: String,
    pub session_references: Vec<BridgeSessionReference>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BridgeDraftBackend {
    Native {
        route: Option<BridgeNewThreadModelRoute>,
        service_tier: Option<String>,
    },
    Acp {
        account_id: String,
        expected_connection_revision: u64,
        selections: Vec<BridgeDraftAcpSelection>,
        legacy_mode: Option<BridgeAcpModeId>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeDraftAcpSelection {
    pub id: BridgeAcpConfigId,
    pub value: BridgeAcpConfigValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpDraftConfiguration {
    pub account_id: String,
    pub connection_revision: u64,
    pub server_version: Option<String>,
    pub fetched_at: i64,
    pub options: Option<Vec<BridgeAcpConfigOption>>,
    pub modes: Option<BridgeAcpModeState>,
}

#[derive(Debug, Clone)]
pub enum BridgeAcpConfigCacheState {
    Loading,
    Ready {
        snapshot: BridgeAcpDraftConfiguration,
    },
    Stale {
        snapshot: BridgeAcpDraftConfiguration,
        refreshing: bool,
        failure: Option<super::types::BridgeAcpAuthFailure>,
    },
    Failed {
        failure: super::types::BridgeAcpAuthFailure,
    },
    AuthenticationRequired,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeDraftStartRequest {
    pub thread_id: String,
    pub workspace_id: String,
    pub expected_revision: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, Copy)]
pub enum BridgeDraftStartPhase {
    Frozen,
    WorkspacePrepared,
    Promoted,
    BackendOpening,
    BackendReady,
    Published,
    InputDispatching,
}

#[derive(Debug, Clone)]
pub enum BridgeDraftStartState {
    Starting {
        phase: BridgeDraftStartPhase,
    },
    BackendRejected {
        error: BridgeAcpBusinessFailure,
    },
    NativeSubmitted {
        response: StartNewThreadResponse,
    },
    NativeNeedsInput {
        thread: super::types::BridgeThread,
        error: BridgeError,
    },
    AcpSubmitted {
        target: BridgeAcpSessionTarget,
        receipt: BridgeAcpComposerReceipt,
    },
    AcpNeedsInput {
        thread_id: String,
        error: BridgeAcpBusinessFailure,
    },
}

#[derive(Debug, Clone)]
pub enum BridgeDraftStartEvent {
    Progress(BridgeThreadPreparationProgress),
    State(Box<BridgeDraftStartState>),
    Failed(BridgeAcpBusinessError),
}

impl TryFrom<BridgeDraftStartRequest> for studio::DraftStartRequest {
    type Error = BridgeError;

    fn try_from(request: BridgeDraftStartRequest) -> Result<Self, BridgeError> {
        Ok(Self {
            thread_id: studio::ThreadId::new(request.thread_id)?,
            workspace_id: request.workspace_id,
            expected_revision: request.expected_revision,
            operation_id: request.operation_id,
        })
    }
}

pub async fn studio_submit_session_draft(
    request: BridgeDraftStartRequest,
    sink: StreamSink<BridgeDraftStartEvent>,
) -> Result<(), BridgeAcpBusinessError> {
    let progress = sink.clone();
    let observer: studio::ThreadPreparationObserver = Arc::new(move |update| {
        let _ = progress.add(BridgeDraftStartEvent::Progress(update.into()));
    });
    let result = async {
        let state = active_bridge()
            .await?
            .studio
            .submit_session_draft(request.try_into()?, Some(observer))
            .await
            .map_err(BridgeError::from)?;
        start_state(state)
    }
    .await;
    let _ = sink.add(match result {
        Ok(state) => BridgeDraftStartEvent::State(Box::new(state)),
        Err(error) => BridgeDraftStartEvent::Failed(error),
    });
    Ok(())
}

pub async fn studio_read_session_draft_start(
    request: BridgeDraftStartRequest,
) -> Result<Option<BridgeDraftStartState>, BridgeAcpBusinessError> {
    active_bridge()
        .await?
        .studio
        .read_draft_start(request.try_into()?)
        .await
        .map_err(BridgeError::from)?
        .map(start_state)
        .transpose()
}

pub async fn studio_cancel_session_draft_start(
    request: BridgeDraftStartRequest,
) -> Result<bool, BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .cancel_session_draft_start(&request.try_into()?))
}

fn start_state(
    state: studio::DraftStartState,
) -> Result<BridgeDraftStartState, BridgeAcpBusinessError> {
    use studio::DraftStartState::*;
    let phase = match state {
        Frozen => BridgeDraftStartPhase::Frozen,
        WorkspacePrepared { .. } => BridgeDraftStartPhase::WorkspacePrepared,
        Promoted => BridgeDraftStartPhase::Promoted,
        BackendOpening => BridgeDraftStartPhase::BackendOpening,
        BackendRejected { error } => {
            return Ok(BridgeDraftStartState::BackendRejected {
                error: failure(error)?,
            });
        }
        BackendReady { .. } => BridgeDraftStartPhase::BackendReady,
        Published => BridgeDraftStartPhase::Published,
        InputDispatching => BridgeDraftStartPhase::InputDispatching,
        Settled { receipt } => {
            return Ok(BridgeDraftStartState::NativeSubmitted {
                response: StartNewThreadResponse {
                    thread: bridge_thread(thread_from_record(receipt.thread)),
                    receipt: SubmitPromptResponse {
                        thread_id: receipt.submission.thread_id,
                        input_id: receipt.submission.input_id,
                        revision: receipt.submission.cursor,
                    },
                },
            });
        }
        NativeNeedsInput { thread, error } => {
            return Ok(BridgeDraftStartState::NativeNeedsInput {
                thread: bridge_thread(thread_from_record(*thread)),
                error: error.into(),
            });
        }
        AcpSettled { target, receipt } => {
            return Ok(BridgeDraftStartState::AcpSubmitted {
                target: target.into(),
                receipt: composer_receipt(receipt),
            });
        }
        AcpNeedsInput { thread_id, error } => {
            return Ok(BridgeDraftStartState::AcpNeedsInput {
                thread_id,
                error: failure(error)?,
            });
        }
    };
    Ok(BridgeDraftStartState::Starting { phase })
}

pub async fn studio_open_session_draft(
    workspace_id: Option<String>,
) -> Result<BridgeSessionDraft, BridgeError> {
    let draft = active_bridge()
        .await?
        .studio
        .sessions()
        .get_or_create_session_draft_for_workspace(workspace_id)
        .await?;
    draft_view(draft)
}

pub async fn studio_read_session_retry_input(
    thread_id: String,
) -> Result<Option<BridgeSessionDraft>, BridgeError> {
    active_bridge()
        .await?
        .studio
        .sessions()
        .read_session_retry_input(studio::ThreadId::new(thread_id)?)
        .await?
        .map(draft_view)
        .transpose()
}

pub async fn studio_discard_session_retry_input(
    thread_id: String,
    operation_id: String,
) -> Result<(), BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .discard_session_retry_input(studio::ThreadId::new(thread_id)?, operation_id)
        .await?)
}

pub async fn studio_save_session_draft(
    thread_id: String,
    expected_revision: u64,
    content: BridgeSessionDraftContent,
) -> Result<BridgeSessionDraft, BridgeError> {
    let draft = active_bridge()
        .await?
        .studio
        .sessions()
        .save_session_draft(
            studio::ThreadId::new(thread_id)?,
            expected_revision,
            content.try_into()?,
        )
        .await?;
    draft_view(draft)
}

pub async fn studio_reopen_session_draft(
    request: BridgeDraftStartRequest,
) -> Result<BridgeSessionDraft, BridgeError> {
    let draft = active_bridge()
        .await?
        .studio
        .sessions()
        .reopen_session_draft(request.try_into()?)
        .await?;
    draft_view(draft)
}

pub async fn studio_discard_session_draft(
    thread_id: String,
    expected_revision: u64,
) -> Result<(), BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .sessions()
        .discard_session_draft(studio::ThreadId::new(thread_id)?, expected_revision)
        .await?)
}

pub async fn studio_add_session_draft_attachments(
    thread_id: String,
    expected_revision: u64,
    upload_operation: String,
    sources: Vec<BridgeComposerAttachmentSource>,
) -> Result<BridgeSessionDraft, BridgeError> {
    let draft = active_bridge()
        .await?
        .studio
        .add_session_draft_attachments(
            studio::ThreadId::new(thread_id)?,
            expected_revision,
            upload_operation,
            sources.into_iter().map(Into::into).collect(),
        )
        .await?;
    draft_view(draft)
}

pub async fn studio_remove_session_draft_attachment(
    thread_id: String,
    expected_revision: u64,
    attachment_id: String,
) -> Result<BridgeSessionDraft, BridgeError> {
    let draft = active_bridge()
        .await?
        .studio
        .sessions()
        .remove_session_draft_attachment(
            studio::ThreadId::new(thread_id)?,
            expected_revision,
            attachment_id,
        )
        .await?;
    draft_view(draft)
}

pub async fn studio_read_session_draft_attachment(
    thread_id: String,
    attachment_id: String,
) -> Result<Vec<u8>, BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .sessions()
        .read_session_draft_attachment(studio::ThreadId::new(thread_id)?, attachment_id)
        .await?)
}

pub async fn studio_read_acp_draft_configuration(
    account_id: String,
    expected_connection_revision: u64,
    refresh: bool,
) -> Result<BridgeAcpConfigCacheState, BridgeAcpBusinessError> {
    use studio::AcpConfigCacheState as State;
    let state = active_bridge()
        .await?
        .studio
        .accounts()
        .read_acp_initial_configuration(&account_id, expected_connection_revision, refresh)
        .await
        .map_err(BridgeError::from)?;
    Ok(match state {
        State::Loading => BridgeAcpConfigCacheState::Loading,
        State::Ready { snapshot } => BridgeAcpConfigCacheState::Ready {
            snapshot: draft_configuration(*snapshot)?,
        },
        State::Stale {
            snapshot,
            refreshing,
            failure,
        } => BridgeAcpConfigCacheState::Stale {
            snapshot: draft_configuration(*snapshot)?,
            refreshing,
            failure: failure.map(bridge_acp_auth_failure),
        },
        State::Failed { failure } => BridgeAcpConfigCacheState::Failed {
            failure: bridge_acp_auth_failure(failure),
        },
        State::AuthenticationRequired => BridgeAcpConfigCacheState::AuthenticationRequired,
    })
}

fn draft_view(source: studio::SessionDraft) -> Result<BridgeSessionDraft, BridgeError> {
    let content = source.content;
    let backend = match content.backend {
        studio::DraftBackend::Native {
            route,
            service_tier,
        } => BridgeDraftBackend::Native {
            route: route.map(Into::into),
            service_tier,
        },
        studio::DraftBackend::Acp {
            account_id,
            expected_connection_revision,
            selections,
            legacy_mode,
        } => BridgeDraftBackend::Acp {
            account_id,
            expected_connection_revision,
            selections: selections
                .into_iter()
                .map(draft_selection)
                .collect::<Result<_, _>>()?,
            legacy_mode: legacy_mode.map(|mode| BridgeAcpModeId {
                value: mode.to_string(),
            }),
        },
    };
    Ok(BridgeSessionDraft {
        session_id: source.identity.session_id.into_string(),
        agent_id: source.identity.agent_id.into_string(),
        thread_id: source.identity.thread_id.into_string(),
        revision: source.revision,
        active_start: source.active_start.map(|request| BridgeDraftStartRequest {
            thread_id: request.thread_id.into_string(),
            workspace_id: request.workspace_id,
            expected_revision: request.expected_revision,
            operation_id: request.operation_id,
        }),
        content: BridgeSessionDraftContent {
            workspace_id: content.workspace_id,
            workspace_mode: match content.workspace_mode {
                studio::ThreadWorkspaceMode::Local => BridgeAcpWorkspaceMode::Local,
                studio::ThreadWorkspaceMode::Worktree => BridgeAcpWorkspaceMode::Worktree,
            },
            worktree_base_ref: content.worktree_base_ref,
            mode: content.mode.as_str().to_owned(),
            delegation_mode: content.delegation_mode.map(Into::into),
            delegation_preference: content.delegation_preference.map(Into::into),
            backend,
            text: content.text,
            session_references: content
                .session_references
                .into_iter()
                .map(Into::into)
                .collect(),
        },
        attachments: source
            .attachments
            .into_iter()
            .map(|attachment| BridgeDraftAttachment {
                id: attachment.id,
                filename: attachment.filename,
                byte_size: attachment.resource.byte_len(),
                media_type: attachment.resource.media_type().to_owned(),
            })
            .collect(),
    })
}

fn draft_selection(
    selection: studio::DraftAcpSelection,
) -> Result<BridgeDraftAcpSelection, BridgeError> {
    let value = match selection.value {
        acp_schema::SessionConfigOptionValue::ValueId { value } => BridgeAcpConfigValue::ValueId {
            value: BridgeAcpConfigValueId {
                value: value.to_string(),
            },
        },
        acp_schema::SessionConfigOptionValue::Boolean { value } => {
            BridgeAcpConfigValue::Boolean { value }
        }
        _ => {
            return Err(studio::StudioError::invalid_argument(
                "unsupported draft ACP option value",
            )
            .into());
        }
    };
    Ok(BridgeDraftAcpSelection {
        id: BridgeAcpConfigId {
            value: selection.id.to_string(),
        },
        value,
    })
}

impl TryFrom<BridgeSessionDraftContent> for studio::SessionDraftContent {
    type Error = BridgeError;

    fn try_from(source: BridgeSessionDraftContent) -> Result<Self, Self::Error> {
        let backend = match source.backend {
            BridgeDraftBackend::Native {
                route,
                service_tier,
            } => studio::DraftBackend::Native {
                route: route.map(Into::into),
                service_tier,
            },
            BridgeDraftBackend::Acp {
                account_id,
                expected_connection_revision,
                selections,
                legacy_mode,
            } => studio::DraftBackend::Acp {
                account_id,
                expected_connection_revision,
                selections: selections
                    .into_iter()
                    .map(|selection| studio::DraftAcpSelection {
                        id: selection.id.value.into(),
                        value: protocol_config_value(selection.value),
                    })
                    .collect(),
                legacy_mode: legacy_mode.map(|mode| mode.value.into()),
            },
        };
        Ok(Self {
            workspace_id: source.workspace_id,
            workspace_mode: match source.workspace_mode {
                BridgeAcpWorkspaceMode::Local => studio::ThreadWorkspaceMode::Local,
                BridgeAcpWorkspaceMode::Worktree => studio::ThreadWorkspaceMode::Worktree,
            },
            worktree_base_ref: source.worktree_base_ref,
            mode: studio::mode::ThreadModeId::new(source.mode).map_err(anyhow::Error::from)?,
            delegation_mode: source.delegation_mode.map(Into::into),
            delegation_preference: source.delegation_preference.map(Into::into),
            backend,
            text: source.text,
            session_references: source
                .session_references
                .into_iter()
                .map(Into::into)
                .collect(),
        })
    }
}
