//! Native Composer's physical source, upload and catalog adapter.
use std::path::PathBuf;

use any_agent::thread::ThreadSnapshot;
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_model::attachment_delivery::FileFacts;
use pl_studio_session::{
    composer_staging::Operation,
    session_service::{
        NativeAttachmentBatch, NativeAttachmentPart, NativeAttachmentPreparation,
        NativeAttachmentPublication, NativeAttachmentWrite, NativePromptHost, PromptSkills,
    },
};
use pl_studio_storage::{
    attachments::{AttachmentPublication, AttachmentPublicationUncertain},
    paths::StudioPaths,
};
use tokio_util::sync::CancellationToken;

use super::super::composer::source::{PreparedSource, sources};
use crate::studio::{
    StudioStore, StudioThreadFactory, store::attachment::authority::ComposerDestination,
};
use crate::{
    AttachmentRecord, AttachmentStorage, ComposerAttachmentSource, DraftAttachment,
    HostAttachmentAuthorization,
};

pub(in crate::studio::runtime) struct NativePromptAdapter {
    pub(in crate::studio::runtime) store: StudioStore,
    pub(in crate::studio::runtime) factory: StudioThreadFactory,
    pub(in crate::studio::runtime) observations:
        crate::session::native_delivery::ThreadObservations,
}

impl NativePromptHost for NativePromptAdapter {
    fn await_prompt_history<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.observations.synchronize(Some(thread_id)))
    }

    fn freeze_session_references<'a>(
        &'a self,
        thread_id: &'a str,
        snapshot: &'a ThreadSnapshot,
        sources: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<pl_studio_session::prompt_input::SessionReferenceCut>>> {
        Box::pin(async move {
            self.factory
                .reference_history()?
                .freeze(thread_id, snapshot, sources, cancel)
                .await
        })
    }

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

    fn prepare_prompt_skills<'a>(
        &'a self,
        thread_id: &'a str,
        text: &'a str,
        thread: &'a ThreadSnapshot,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<PromptSkills>> {
        Box::pin(async move {
            let Some(catalog) = self
                .factory
                .binding_snapshot(thread_id)
                .and_then(|b| b.catalog)
            else {
                return Ok(PromptSkills::default());
            };
            let documents = catalog.load_user_documents(text, &[], cancel).await?;
            let mut loaded: Vec<_> = documents.iter().map(|d| d.summary.name.clone()).collect();
            for record in thread.extensions.values().filter(|record| {
                record.payload.format() == pl_tool::skill::SKILL_VIEW_EXTENSION_FORMAT
            }) {
                if let Some(skill) = pl_tool::skill::saved_skill_document(&record.payload)? {
                    loaded.push(skill.name);
                }
            }
            let suggestions = pl_tool::skill::build_skill_suggestions_from_catalog(
                catalog.snapshot(),
                text,
                &loaded,
            );
            Ok(PromptSkills {
                documents,
                suggestions,
            })
        })
    }
}

struct NativeIo {
    store: StudioStore,
    thread_id: String,
    destination: Option<ComposerDestination>,
    sources: Vec<PreparedSource>,
    cancel: CancellationToken,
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
        location_slots: Vec<usize>,
    ) -> BoxFuture<'static, Result<NativeAttachmentBatch>> {
        Box::pin(async move {
            let mut parts = Vec::with_capacity(self.sources.len());
            let mut authorities = Vec::new();
            let mut uploads = Vec::new();
            for source in &self.sources {
                if self.cancel.is_cancelled() {
                    anyhow::bail!("attachment preparation cancelled");
                }
                let destination = self
                    .destination
                    .as_ref()
                    .context("attachment destination missing")?;
                let record = source
                    .archive(destination, &self.thread_id, &self.cancel)
                    .await?;
                let AttachmentStorage::Retained {
                    original,
                    normalized,
                    ..
                } = &record.storage
                else {
                    anyhow::bail!("attachment archive missing");
                };
                if destination.remote {
                    authorities.push(destination.archive_authority(&record, &self.cancel).await?);
                } else if location_slots.contains(&source.facts.slot) {
                    let location = destination.working_copy(&record, &self.cancel).await?;
                    location.note(false)?;
                    uploads.extend(location.temporary);
                }
                let content = if source.facts.bytes.is_some() {
                    pl_model::runtime::attachment_content(
                        normalized.as_ref().unwrap_or(original).clone(),
                        source.facts.modality,
                    )?
                } else {
                    // An image which could not be safely decoded can only be
                    // referenced. Do not re-open it as a generic inline file.
                    pl_model::runtime::location_attachment_content(
                        record.id.clone(),
                        record.media_type.clone(),
                        source.facts.modality,
                    )?
                };
                parts.push(NativeAttachmentPart { record, content });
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
