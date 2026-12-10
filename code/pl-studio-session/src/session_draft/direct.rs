//! Stable direct first-input identity and the existing persisted fingerprint fence.
use super::{
    DraftStart, Journal,
    files::{draft_document_exists, validate_path, write_json},
};
use anyhow::{Context, Result, ensure};
use pl_protocol::{AgentId, AgentThreadIdentity, SessionId, ThreadId};
use pl_studio_protocol::{
    DraftStartRequest, SessionDraft, SessionDraftContent, StudioError, StudioErrorCode,
    StudioPromptInput,
};
use pl_studio_storage::paths::StudioPaths;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub struct DirectStartInput {
    draft: SessionDraft,
    fingerprint: String,
}

pub fn bind_direct_start(
    paths: StudioPaths,
    content: SessionDraftContent,
    input: &StudioPromptInput,
    fingerprint: String,
) -> Result<(DraftStart, DirectStartInput)> {
    crate::prompt_input::validate_prompt_content(input)?;
    let workspace_id = content
        .workspace_id
        .clone()
        .context("direct first input workspace is missing")?;
    let owner = serde_json::to_vec(&(&workspace_id, &input.input_id))?;
    let id = format!("thread-direct-{}", hex::encode(Sha256::digest(owner)));
    let identity = AgentThreadIdentity {
        // Direct CLI history and run exports retain their existing root identity contract.
        session_id: SessionId::new(&id)?,
        agent_id: AgentId::new(&id)?,
        parent_agent_id: None,
        thread_id: ThreadId::new(id)?,
    };
    let mut start = DraftStart::bind(
        paths,
        DraftStartRequest {
            thread_id: identity.thread_id.clone(),
            workspace_id,
            expected_revision: 0,
            operation_id: input.input_id.clone(),
        },
    )?;
    start.set_fingerprint(fingerprint.clone());
    Ok((
        start,
        DirectStartInput {
            fingerprint,
            draft: SessionDraft {
                identity,
                revision: 0,
                content,
                attachments: Vec::new(),
                active_start: None,
            },
        },
    ))
}

impl DraftStart {
    /// Loads the existing direct input, or retains its exact fingerprint before a new draft is written.
    pub async fn load_direct_start(
        self: &Arc<Self>,
        seed: DirectStartInput,
    ) -> Result<std::result::Result<(SessionDraft, bool), Journal>> {
        self.check_cancelled()?;
        let worker = self.clone();
        tokio::task::spawn_blocking(move || {
            if !worker.target().try_exists()? {
                validate_path(worker.paths(), worker.source())?;
                std::fs::create_dir_all(worker.source())?;
            }
            let root = worker.root()?;
            if let Some(saved) = worker.direct_request()? {
                ensure!(
                    saved == seed.fingerprint,
                    StudioError::new(
                        StudioErrorCode::Conflict,
                        "first input request content changed",
                        false
                    )
                );
            } else {
                ensure!(
                    root == worker.source(),
                    "direct first input ownership is missing"
                );
                write_json(
                    worker.paths(),
                    &root.join("direct-input.json"),
                    &seed.fingerprint,
                )?;
            }
            if let Some(journal) = worker.journal()?.filter(|journal| !journal.can_prepare()) {
                return Ok::<_, anyhow::Error>(Err(journal));
            }
            if draft_document_exists(worker.paths(), &root.join("draft.json"))? {
                Ok(Ok((worker.read_draft()?, false)))
            } else {
                Ok(Ok((seed.draft, true)))
            }
        })
        .await?
    }
}
