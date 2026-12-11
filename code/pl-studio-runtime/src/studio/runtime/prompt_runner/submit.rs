//! Native Composer's physical source, upload and catalog adapter.
use std::{path::PathBuf, sync::Arc};

use any_agent::{context::ContextContent, thread::ThreadSnapshot};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_model::attachment_delivery::{
    BoundMethods, Cause, Chosen, FileFacts, FileMethod, Method, MethodFailure, Quote, prepare_batch,
};
use pl_studio_session::{
    composer_staging::Operation,
    session_service::{
        NativeAttachmentBatch, NativeAttachmentPart, NativeAttachmentPreparation,
        NativeAttachmentPublication, NativeAttachmentWrite, NativePromptHost,
    },
};
use pl_studio_storage::{
    attachments::{AttachmentPublication, AttachmentPublicationUncertain},
    paths::StudioPaths,
};
use tokio_util::sync::CancellationToken;

use super::super::{
    StudioRuntime, StudioSubmitPromptRequest, StudioSubmitPromptResponse,
    composer::source::{PreparedSource, sources},
    session_draft::DraftStart,
};
use crate::studio::{
    StudioStore, StudioThreadFactory,
    store::attachment::authority::{ComposerDestination, FileVersion},
};
use crate::{
    AttachmentRecord, AttachmentStorage, ComposerAttachmentSource, DraftAttachment,
    HostAttachmentAuthorization,
};

impl StudioRuntime {
    /// Atomically submits an immediate prompt to the canonical Thread.
    pub async fn submit_prompt_command(
        &self,
        thread_id: String,
        request: crate::SubmitPromptRequest,
    ) -> Result<StudioSubmitPromptResponse> {
        self.sessions()
            .submit_prompt_command(thread_id, request)
            .await
    }

    pub async fn submit_prompt(
        &self,
        request: StudioSubmitPromptRequest,
    ) -> Result<StudioSubmitPromptResponse> {
        self.sessions().submit_prompt(request).await
    }

    pub(in crate::studio::runtime) async fn submit_native_draft_input(
        &self,
        request: StudioSubmitPromptRequest,
        start: &Arc<DraftStart>,
    ) -> Result<StudioSubmitPromptResponse> {
        self.sessions()
            .submit_native_draft_input(request, start)
            .await
    }

    pub(in crate::studio::runtime) fn ensure_prompt_runtime_ready(&self) -> Result<()> {
        self.sessions().require_prompt_runtime_ready()
    }
}

pub(in crate::studio::runtime) struct NativePromptAdapter {
    pub(in crate::studio::runtime) store: StudioStore,
    pub(in crate::studio::runtime) factory: StudioThreadFactory,
}

impl NativePromptHost for NativePromptAdapter {
    fn freeze_attachment_preparation(
        &self,
        thread_id: &str,
        has_attachments: bool,
        cancel: CancellationToken,
    ) -> Result<Box<dyn NativeAttachmentPreparation>> {
        Ok(Box::new(NativeIo {
            store: self.store.clone(),
            thread_id: thread_id.to_owned(),
            destination: if has_attachments {
                Some(self.store.composer_destination(thread_id)?)
            } else {
                None
            },
            sources: Vec::new(),
            cancel,
        }))
    }

    fn skill_suggestions(
        &self,
        thread_id: &str,
        text: &str,
        thread: &ThreadSnapshot,
    ) -> Option<String> {
        self.factory.skill_suggestions(thread_id, text, thread)
    }
}

struct NativeIo {
    store: StudioStore,
    thread_id: String,
    destination: Option<ComposerDestination>,
    sources: Vec<PreparedSource>,
    cancel: CancellationToken,
}

struct NativePart {
    record: AttachmentRecord,
    content: ContextContent,
    authorities: Vec<HostAttachmentAuthorization>,
    temporary: Option<tempfile::TempDir>,
}

impl NativeAttachmentPreparation for NativeIo {
    fn read_sources<'a>(
        &'a mut self,
        operation: &'a Operation,
        inputs: &'a [ComposerAttachmentSource],
    ) -> BoxFuture<'a, Result<Vec<FileFacts>>> {
        Box::pin(async move {
            self.sources = sources(operation, inputs).await?;
            Ok(self
                .sources
                .iter()
                .map(|source| source.facts.clone())
                .collect())
        })
    }

    fn retain_retry_sources<'a>(
        &'a self,
        paths: &'a StudioPaths,
        destination: PathBuf,
    ) -> BoxFuture<'a, Result<Vec<DraftAttachment>>> {
        Box::pin(super::super::session_draft::retain_draft_attachments(
            paths,
            destination,
            &self.sources,
            &self.cancel,
        ))
    }

    fn prepare_batch(
        self: Box<Self>,
        facts: Vec<FileFacts>,
        locations: Vec<Chosen>,
        snapshots: Vec<Chosen>,
    ) -> BoxFuture<'static, Result<NativeAttachmentBatch>> {
        Box::pin(async move {
            let methods = BoundMethods::new(
                vec![
                    Method::new(NativeRetention::new(false, snapshots)),
                    Method::new(NativeRetention::new(true, locations)),
                ],
                vec![],
            )
            .map_err(anyhow::Error::from_boxed)?;
            let prepared = prepare_batch(&*self, &facts, &methods).await?;
            let mut parts = Vec::with_capacity(prepared.len());
            let mut authorities = Vec::new();
            let mut uploads = Vec::new();
            for part in prepared {
                parts.push(NativeAttachmentPart {
                    record: part.record,
                    content: part.content,
                });
                authorities.extend(part.authorities);
                uploads.extend(part.temporary);
            }
            Ok(NativeAttachmentBatch {
                parts,
                write: Box::new(NativeCatalogWrite {
                    store: self.store,
                    authorities,
                    uploads,
                }),
            })
        })
    }
}

struct NativeCatalogWrite {
    store: StudioStore,
    authorities: Vec<HostAttachmentAuthorization>,
    uploads: Vec<tempfile::TempDir>,
}

impl NativeAttachmentWrite for NativeCatalogWrite {
    fn publish<'a>(
        &'a mut self,
        thread_id: &'a str,
        records: Vec<AttachmentRecord>,
    ) -> BoxFuture<'a, Result<Box<dyn NativeAttachmentPublication<'a> + 'a>>> {
        Box::pin(async move {
            let uploads = std::mem::take(&mut self.uploads);
            let write = self
                .store
                .record_attachments(thread_id, records, std::mem::take(&mut self.authorities))
                .await;
            match write {
                Ok(catalog) => Ok(Box::new(NativeCatalogPublication { catalog, uploads })
                    as Box<dyn NativeAttachmentPublication<'a> + 'a>),
                Err(error) => {
                    if error.is::<AttachmentPublicationUncertain>() {
                        for upload in uploads {
                            let _kept = upload.keep();
                        }
                    }
                    Err(error)
                }
            }
        })
    }
}

struct NativeCatalogPublication<'a> {
    catalog: Option<AttachmentPublication<'a, HostAttachmentAuthorization>>,
    uploads: Vec<tempfile::TempDir>,
}

impl<'a> NativeAttachmentPublication<'a> for NativeCatalogPublication<'a> {
    fn accept(self: Box<Self>) {
        for upload in self.uploads {
            let _kept = upload.keep();
        }
    }

    fn rollback(self: Box<Self>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Self { catalog, uploads } = *self;
            let result = match catalog {
                Some(catalog) => catalog.rollback().await,
                None => Ok(()),
            };
            drop(uploads);
            result
        })
    }
}

struct NativeRetention {
    location: bool,
    slots: Vec<usize>,
}

impl NativeRetention {
    fn new(location: bool, choices: Vec<pl_model::attachment_delivery::Chosen>) -> Self {
        Self {
            location,
            slots: choices.into_iter().map(|choice| choice.slot).collect(),
        }
    }
}

impl FileMethod<NativeIo, NativePart> for NativeRetention {
    fn id(&self) -> &'static str {
        if self.location {
            "native-location"
        } else {
            "native-snapshot"
        }
    }
    fn cost_keys(&self) -> &[&'static str] {
        &[]
    }
    fn is_location(&self) -> bool {
        self.location
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        Ok(self.slots.contains(&file.slot).then_some(Quote {
            preference: 0,
            costs: vec![],
            compatible: vec![],
        }))
    }
    async fn prepare(&self, io: &NativeIo, file: &FileFacts) -> Result<NativePart, MethodFailure> {
        if io.cancel.is_cancelled() {
            return Err(MethodFailure::Cancelled);
        }
        prepare_native_part(io, file, self.location)
            .await
            .map_err(|error| MethodFailure::Failed(error.into_boxed_dyn_error()))
    }
}

async fn prepare_native_part(
    io: &NativeIo,
    file: &FileFacts,
    location: bool,
) -> Result<NativePart> {
    let source = &io.sources[file.slot];
    let destination = io
        .destination
        .as_ref()
        .context("attachment destination was not prepared")?;
    let media_type = if location {
        source.original_media_type
    } else {
        file.media_type
            .as_deref()
            .context("attachment MIME missing")?
    };
    let thread_id = &io.thread_id;
    let cancel = &io.cancel;
    let store = destination.resource_store.clone();
    let (storage, content, authorities, temporary) = if location {
        let prepared = source.location(destination, thread_id, cancel).await?;
        prepared.note(destination.remote)?;
        let storage = source.position_storage(&prepared, &store).await?;
        let content = pl_model::runtime::location_attachment_content(
            source.id.clone(),
            media_type.into(),
            file.modality,
        )?;
        (
            storage,
            content,
            vec![prepared.authorization],
            prepared.temporary,
        )
    } else {
        let reference = source.retain(&store, cancel.clone()).await?;
        let storage = AttachmentStorage::Snapshot {
            resource_id: reference.id().into(),
            byte_size: reference.byte_len(),
        };
        let mut authorities: Vec<_> = source
            .host_authorization(&destination.session_id, thread_id)?
            .into_iter()
            .collect();
        if destination.remote {
            // A later model can use the exact retained bytes even if the user's
            // original Host file has moved. This authority names the archive only.
            let path = tokio::fs::canonicalize(destination.resources.join(
                pl_studio_storage::resource_store::resource_key(reference.id())?,
            ))
            .await?;
            let version = FileVersion::read(&tokio::fs::File::open(&path).await?).await?;
            authorities.push(HostAttachmentAuthorization::new(
                &destination.session_id,
                thread_id,
                &source.id,
                path,
                source.filename.clone(),
                &version,
            )?);
        }
        let content = pl_model::runtime::attachment_content(reference, file.modality)?;
        (storage, content, authorities, None)
    };
    Ok(NativePart {
        record: source.record(thread_id, storage)?,
        content,
        authorities,
        temporary,
    })
}
