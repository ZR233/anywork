//! Shared prompt validation, immutable identity, and Native accepted-input replay.
use any_agent::{context::OpaquePayload, thread::AgentHost};
use anyhow::{Result, bail};
use pl_studio_protocol::{ComposerAttachmentSource, MessagePresentation, StudioPromptInput};
use pl_studio_storage::records::AttachmentRecord;
use sha2::{Digest, Sha256};

use crate::session_draft::StudioSubmitPromptResponse;

/// Studio UI 提交 prompt 的请求。
///
/// runtime 只负责产品投影；Turn ID、FIFO、取消与 canonical Thread 全部由
/// `any_agent::thread::AgentHost` 对应的 owner 管理。
pub struct StudioSubmitPromptRequest {
    pub thread_id: String,
    pub input: StudioPromptInput,
    pub options: StudioSubmitPromptOptions,
}

/// Studio UI 提交 prompt 的附加选项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudioSubmitPromptOptions {
    pub presentation: MessagePresentation,
    /// Existing-Thread user submissions carry the route revision observed by
    /// their caller. Initial submission of an explicitly routed new Thread has
    /// no prior Client mirror and remains in the same lifecycle transaction.
    pub expected_model_route_revision: Option<u64>,
    /// Tightens this input's model-step budget without changing the Thread default.
    /// Child submissions remain bounded by the existing child policy.
    pub max_model_steps: Option<std::num::NonZeroU32>,
}

pub fn validate_prompt_content(input: &StudioPromptInput) -> Result<()> {
    crate::composer_staging::validate_operation_id(&input.input_id)?;
    if input.text.trim().is_empty() && input.attachments.is_empty() {
        bail!("prompt is empty");
    }
    Ok(())
}

/// Canonical fingerprint over the original input sources. No upload or file read occurs here.
pub fn input_fingerprint(text: &str, attachments: &[ComposerAttachmentSource]) -> String {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(text.as_bytes());
    for input in attachments {
        match input {
            ComposerAttachmentSource::LocalFile {
                path,
                security_bookmark,
            } => {
                part(b"local-file");
                part(path.as_os_str().as_encoded_bytes());
                part(security_bookmark.as_deref().unwrap_or_default());
            }
            ComposerAttachmentSource::Bytes { filename, bytes } => {
                part(b"bytes");
                part(filename.as_bytes());
                part(bytes);
            }
            ComposerAttachmentSource::RemoteUrl { url, filename } => {
                part(b"url");
                part(url.as_bytes());
                part(filename.as_deref().unwrap_or_default().as_bytes());
            }
            ComposerAttachmentSource::Retained {
                reference,
                filename,
                ..
            } => {
                part(b"retained");
                part(reference.id().as_bytes());
                part(&reference.byte_len().to_le_bytes());
                part(filename.as_bytes());
            }
        }
    }
    hex::encode(hash.finalize())
}

/// Frozen submission identity for Native Current. Used for both initial and post-prepare
/// replay checks; attachment authorization remains with the publication host.
#[derive(Clone)]
pub struct PromptIdentity {
    id: String,
    text: String,
    fingerprint: String,
    presentation: MessagePresentation,
    has_attachments: bool,
}

impl PromptIdentity {
    pub fn freeze(input: &StudioPromptInput, presentation: MessagePresentation) -> Self {
        Self {
            id: input.input_id.clone(),
            text: input.text.clone(),
            fingerprint: input_fingerprint(&input.text, &input.attachments),
            presentation,
            has_attachments: !input.attachments.is_empty(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn payload(&self, attachments: &[AttachmentRecord]) -> Result<OpaquePayload> {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct PromptPayload<'a> {
            text: &'a str,
            input_fingerprint: &'a str,
            presentation: MessagePresentation,
            attachments: &'a [AttachmentRecord],
        }
        Ok(OpaquePayload::new(
            "pl.studio.prompt",
            2,
            serde_json::to_string(&PromptPayload {
                text: &self.text,
                input_fingerprint: &self.fingerprint,
                presentation: self.presentation,
                attachments,
            })?,
        )?)
    }

    pub fn accepted(
        &self,
        thread: &AgentHost,
        thread_id: &str,
    ) -> Result<Option<StudioSubmitPromptResponse>> {
        let snapshot = thread.snapshot();
        let Some(previous) = snapshot
            .inputs
            .iter()
            .find(|record| record.input.id == self.id)
        else {
            return Ok(None);
        };
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct AcceptedPrompt {
            text: String,
            input_fingerprint: Option<String>,
            presentation: MessagePresentation,
            attachments: Vec<serde::de::IgnoredAny>,
        }
        let accepted: AcceptedPrompt = serde_json::from_str(previous.input.payload.content())?;
        let same = match accepted.input_fingerprint {
            Some(fingerprint) => fingerprint == self.fingerprint,
            None => {
                !self.has_attachments
                    && accepted.attachments.is_empty()
                    && accepted.text == self.text
            }
        };
        anyhow::ensure!(
            same && accepted.presentation == self.presentation,
            "input identity conflicts with an accepted prompt"
        );
        Ok(Some(StudioSubmitPromptResponse {
            thread_id: thread_id.into(),
            input_id: previous.input.id.clone(),
            cursor: previous.accepted_sequence,
        }))
    }
}

pub fn submission_step_limit(
    requested: Option<std::num::NonZeroU32>,
    is_root: bool,
) -> any_agent::thread::ModelStepLimit {
    use any_agent::thread::ModelStepLimit;
    let policy = if is_root {
        ModelStepLimit::Unlimited
    } else {
        crate::child_factory::CHILD_MODEL_STEP_LIMIT
    };
    match (policy, requested) {
        (policy, None) => policy,
        (ModelStepLimit::Unlimited, Some(limit)) => ModelStepLimit::Limited(limit),
        (ModelStepLimit::Limited(policy), Some(limit)) => {
            ModelStepLimit::Limited(policy.min(limit))
        }
    }
}

#[cfg(test)]
mod budget_tests {
    use super::submission_step_limit;
    use any_agent::thread::ModelStepLimit;
    use std::num::NonZeroU32;

    #[test]
    fn explicit_submission_budget_tightens_without_loosening_child_policy() {
        let short = NonZeroU32::new(3).unwrap();
        let large = NonZeroU32::new(1000).unwrap();
        let child_policy = crate::child_factory::CHILD_MODEL_STEP_LIMIT;
        assert_eq!(submission_step_limit(None, true), ModelStepLimit::Unlimited);
        assert_eq!(submission_step_limit(None, false), child_policy);
        assert_eq!(
            submission_step_limit(Some(short), true),
            ModelStepLimit::Limited(short)
        );
        assert_eq!(
            submission_step_limit(Some(short), false),
            ModelStepLimit::Limited(short)
        );
        assert_eq!(submission_step_limit(Some(large), false), child_policy);
    }
}
