//! Draft documents, scope and persistence rules; one encoder for the existing files.
use anyhow::{Context, Result, ensure};
use pl_protocol::ThreadId;
use pl_studio_protocol::{DraftStartRequest, SessionDraft, StudioError, StudioErrorCode};
use pl_studio_storage::paths::StudioPaths;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::Path;

const DRAFT_SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftDocument {
    schema_version: u32,
    draft: SessionDraft,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftScope {
    pub thread_id: ThreadId,
    pub discarding: bool,
    #[serde(default)]
    pub reopening: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_workspace: Option<pl_studio_storage::workspace_identity::WorkspaceIdentity>,
    #[serde(default)]
    pub start: Option<DraftStartRequest>,
}

pub fn load_editable_draft(
    paths: &StudioPaths,
    thread_id: &ThreadId,
    revision: u64,
) -> Result<SessionDraft> {
    let scope = active_scope(paths, thread_id)?;
    if scope.discarding || scope.start.is_some() {
        return Err(StudioError::new(
            StudioErrorCode::Conflict,
            "session draft is not editable",
            false,
        )
        .into());
    }
    load_revision(paths, thread_id, revision)
}

pub fn save_edit(paths: &StudioPaths, draft: &mut SessionDraft) -> Result<()> {
    draft.revision = draft
        .revision
        .checked_add(1)
        .context("draft revision exhausted")?;
    write_draft(paths, draft)
}

pub fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn finish_discard(paths: &StudioPaths, scope: &Path, thread_id: &ThreadId) -> Result<()> {
    let root = paths.draft_session_dir(thread_id.as_str())?;
    validate_path(paths, &root)?;
    match std::fs::remove_dir_all(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    std::fs::remove_file(scope)?;
    Ok(())
}

// The existing JSON slot stores either an active scope or null. Replace it atomically
// so successful handoff has the same durability as saving an editable draft.
pub fn read_draft_scope(paths: &StudioPaths) -> Result<Option<DraftScope>> {
    Ok(read_json::<Option<DraftScope>>(paths, &paths.draft_scope_file()?)?.flatten())
}

pub fn retire_scope_if_matches(paths: &StudioPaths, request: &DraftStartRequest) -> Result<()> {
    if read_draft_scope(paths)?.is_some_and(|scope| {
        scope.thread_id == request.thread_id && scope.start.as_ref() == Some(request)
    }) {
        write_json(
            paths,
            &paths.draft_scope_file()?,
            &Option::<DraftScope>::None,
        )?;
    }
    Ok(())
}

pub fn active_scope(paths: &StudioPaths, thread_id: &ThreadId) -> Result<DraftScope> {
    read_draft_scope(paths)?
        .filter(|scope| scope.thread_id == *thread_id)
        .ok_or_else(|| {
            StudioError::new(
                StudioErrorCode::Conflict,
                "session draft is no longer active",
                false,
            )
            .into()
        })
}

pub fn load_revision(
    paths: &StudioPaths,
    thread_id: &ThreadId,
    expected_revision: u64,
) -> Result<SessionDraft> {
    let draft = read_draft(paths, thread_id)?;
    if draft.revision != expected_revision {
        return Err(StudioError::new(
            StudioErrorCode::StaleRevision,
            "session draft revision changed",
            false,
        )
        .into());
    }
    Ok(draft)
}

pub fn validate_path(paths: &StudioPaths, path: &Path) -> Result<()> {
    use pl_tool::workspace::path_safety::{PathSafetyError, validate_path_for_write};
    validate_path_for_write(paths.home(), path).map_err(|error| {
        let classification = match &error {
            PathSafetyError::OutsideRoot { .. } | PathSafetyError::LinkOrReparse { .. } => {
                StudioError::new(
                    StudioErrorCode::Conflict,
                    "The saved draft path is unsafe",
                    false,
                )
            }
            PathSafetyError::Io { .. } => StudioError::storage(),
        };
        anyhow::Error::new(error).context(classification)
    })
}

pub fn read_json<T: DeserializeOwned>(paths: &StudioPaths, path: &Path) -> Result<Option<T>> {
    validate_path(paths, path)?;
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("could not decode draft state at {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn write_json<T: Serialize>(paths: &StudioPaths, path: &Path, value: &T) -> Result<()> {
    validate_path(paths, path)?;
    let parent = path.parent().context("draft document has no parent")?;
    std::fs::create_dir_all(parent)?;
    pl_tool::workspace::write_file_atomically_in_existing_directory(
        path,
        &serde_json::to_vec(value)?,
    )?;
    Ok(())
}

pub fn read_draft(paths: &StudioPaths, thread_id: &ThreadId) -> Result<SessionDraft> {
    let path = paths
        .draft_session_dir(thread_id.as_str())?
        .join("draft.json");
    read_draft_at(paths, &path, thread_id)
}

pub fn read_draft_at(
    paths: &StudioPaths,
    path: &Path,
    thread_id: &ThreadId,
) -> Result<SessionDraft> {
    let document = read_json::<DraftDocument>(paths, path)?
        .context("active session draft document is missing")?;
    ensure!(
        document.schema_version == DRAFT_SCHEMA_VERSION,
        "unsupported session draft schema"
    );
    ensure!(
        document.draft.identity.thread_id == *thread_id
            && document.draft.identity.parent_agent_id.is_none(),
        "session draft identity does not match its scope pointer"
    );
    Ok(document.draft)
}

pub fn write_draft(paths: &StudioPaths, draft: &SessionDraft) -> Result<()> {
    write_draft_at(
        paths,
        &paths
            .draft_session_dir(draft.identity.thread_id.as_str())?
            .join("draft.json"),
        draft,
    )
}

pub fn write_draft_at(paths: &StudioPaths, file: &Path, draft: &SessionDraft) -> Result<()> {
    let document = DraftDocument {
        schema_version: DRAFT_SCHEMA_VERSION,
        draft: draft.clone(),
    };
    write_json(paths, file, &document)
}

pub(super) fn draft_document_exists(paths: &StudioPaths, path: &Path) -> Result<bool> {
    Ok(read_json::<DraftDocument>(paths, path)?.is_some())
}
