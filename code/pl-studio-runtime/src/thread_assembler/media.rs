//! Persistent raw media and model-owned image projection for Thread tools.
use crate::resource_store::FileResourceStore;
use any_agent::{context::ContextContent, tool::opaque::ToolError};
use pl_tool::media::{RetainedToolMedia, ToolMedia, ToolMediaHost, ToolMediaKind};
use std::sync::Arc;

/// Shared resource host used by Thread tools that archive media bytes.
#[derive(Debug)]
pub(crate) struct MediaHost(pub(crate) FileResourceStore);

impl ToolMediaHost for MediaHost {
    async fn retain(&self, media: ToolMedia) -> Result<RetainedToolMedia, ToolError> {
        let reference = self
            .0
            .retain_bytes(media.bytes.clone(), &media.media_type)
            .await
            .map_err(ToolError::new)?;
        let context = if let Some(image) = media.model_image {
            let projected = if image.media_type == media.media_type
                && image.bytes.as_ref() == media.bytes.as_ref()
            {
                reference.clone()
            } else {
                self.0
                    .retain_bytes(image.bytes, &image.media_type)
                    .await
                    .map_err(ToolError::new)?
            };
            vec![
                pl_model::runtime::attachment_content(projected, crate::AttachmentModality::Image)
                    .map_err(ToolError::new)?,
            ]
        } else {
            let mut context = vec![ContextContent::Resource {
                reference: reference.clone(),
            }];
            match media.kind {
                ToolMediaKind::Image => context.push(ContextContent::Text { text: Arc::from("Image retained as a resource; this prepared model does not advertise image input.") }),
                ToolMediaKind::Audio | ToolMediaKind::Blob => {}
            }
            context
        };
        Ok(RetainedToolMedia { reference, context })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        context::{OpaquePayload, ResourceAccess, ResourceReader},
        model::{
            DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
            ModelToolCall, PreparedModelCall,
        },
        thread::{
            AgentHost, HistoryExport, StepInput, ThreadEffectBatch, ToolDeliveryTarget,
            ToolOutcome, UsageSummary,
            cold::{ColdStoreError, StorageIdleStatus, StoragePressure},
            history_sink::{HistorySink, HistorySinkHandle},
        },
    };
    use std::{collections::VecDeque, io::Cursor, sync::Mutex};

    #[derive(Debug, Clone, Default)]
    struct RecordingSink(Arc<Mutex<Vec<Arc<HistoryExport>>>>);

    impl HistorySink for RecordingSink {
        fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch) {
            let _ = (summary, effect);
        }

        fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
            Ok(())
        }

        fn reserve_operation_output(
            &self,
            _: &str,
            _: &str,
            max: u64,
        ) -> Result<u64, ColdStoreError> {
            Ok(max)
        }

        fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
            Ok(())
        }

        fn release_operation_output(&self, _: &str, _: &str) {}

        fn pressure(&self, _: &str) -> StoragePressure {
            StoragePressure::default()
        }

        fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
            StorageIdleStatus {
                pressure: self.pressure(thread_id),
                reclaimable_thread_bytes: None,
            }
        }

        fn subscribe_pressure(&self, _: &str) -> Option<tokio::sync::watch::Receiver<()>> {
            None
        }

        fn admit(&self, _: &str, write: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
            self.0.lock().unwrap().push(write);
            Ok(())
        }
    }

    struct MediaCalls(VecDeque<(&'static str, &'static str)>);
    impl ModelSession for MediaCalls {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let calls = self
                .0
                .pop_front()
                .map(|(name, input)| {
                    let mut input: serde_json::Value = serde_json::from_str(input).unwrap();
                    if name == "show_files" {
                        // Select the actual normalized attachment from the preceding delivery,
                        // not a guessed resource identity or the removed implicit image selector.
                        let attachment = request
                            .context
                            .records
                            .iter()
                            .rev()
                            .flat_map(|record| record.content.iter().rev())
                            .find_map(|content| match content {
                                ContextContent::Media { payload } => {
                                    pl_model::runtime::decode_attachment(payload).unwrap()
                                }
                                _ => None,
                            })
                            .expect("view_image delivered a normalized attachment");
                        input["files"] = serde_json::json!([{
                            "kind": "attachment",
                            "attachmentId": attachment.reference.id(),
                        }]);
                    }
                    ModelToolCall {
                        call_id: request.attempt_id.clone(),
                        tool_id: "run_code".into(),
                        arguments: OpaquePayload::new(
                            "application/json",
                            1,
                            serde_json::json!({
                                "code":"return tools[args.name](args.input)",
                                "args":{"name":name,"input":input}
                            })
                            .to_string(),
                        )
                        .unwrap(),
                        rejection: None,
                        presentation_contract: None,
                    }
                })
                .into_iter()
                .collect();
            let projection = OpaquePayload::new(
                pl_model::completion::tool_projection::FORMAT,
                pl_model::completion::tool_projection::VERSION,
                serde_json::to_string(&pl_model::completion::tool_projection::ToolProjection {
                    image: Some(pl_model::completion::tool_projection::ImageProjection {
                        max_width: Some(4),
                        max_height: Some(4),
                        media_types: vec!["image/png".into(), "image/jpeg".into()],
                        ..Default::default()
                    }),
                })
                .unwrap(),
            )
            .unwrap();
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: Vec::new(),
                    tool_calls: calls,
                    private_context: None,
                    usage: Default::default(),
                })
            })
            .with_tool_projection(projection))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn media_bindings_keep_original_variant_and_display_receipt_through_cold_history()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(20, 10).write_to(&mut encoded, image::ImageFormat::Png)?;
        let original = encoded.into_inner();
        std::fs::write(root.path().join("capture.png"), &original)?;
        let resource_root = root.path().join("resources");
        let store = FileResourceStore::new(resource_root.clone());
        use super::super::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools};
        use pl_tool::{
            command::{CommandProcessManager, WorkspaceExecutionBinding},
            execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
            workspace::{AgentWorkspace, ToolCapabilityConfig, ToolWorkspace},
        };
        let execution = WorkspaceExecutionBinding::new(
            pl_remote_helper::Executor::local()?,
            root.path().to_str().unwrap(),
        )?;
        let domains = ThreadExecutionDomains::single(
            ToolWorkspace::new(AgentWorkspace::local(root.path())),
            ExecutionDomainLease::new(execution.clone(), "local", None),
            "Workspace",
            Some("local".into()),
        );
        let commands = Arc::new(CommandProcessManager::unbound());
        let tools = StudioThreadTools::with_command_processes(
            StudioWorkspaceTools {
                binding: StudioCommandBinding {
                    execution,
                    domains: Arc::new(domains),
                },
                store: store.clone(),
                capabilities: ToolCapabilityConfig {
                    exec: false,
                    workspace_files: true,
                    skills: false,
                    mcp: false,
                    lsp: false,
                    ask_user: false,
                    git: false,
                },
            },
            commands,
        )
        .await?;
        let history = RecordingSink::default();
        let thread = AgentHost::start(
            "media-bindings".into(),
            DynModelSession::new(MediaCalls(
                [
                    ("view_image", r#"{"path":"capture.png"}"#),
                    ("show_files", r#"{"caption":"  delivered  "}"#),
                ]
                .into(),
            )),
        )?;
        thread
            .attach_history(HistorySinkHandle::new(history.clone()))
            .await?;
        thread
            .set_resources(ResourceAccess::new(store.clone()))
            .await?;
        thread.register_tools(tools.into_registrations()).await?;
        // This test verifies media and cold persistence, independently of automatic Turn scheduling.
        for attempt in ["view", "show"] {
            thread
                .step(StepInput {
                    turn_id: "media".into(),
                    attempt_id: attempt.into(),
                    content: Vec::new(),
                    cancellation: Default::default(),
                })
                .await?;
            let delivery = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                thread.wait_task(&format!("task:{attempt}"), Default::default()),
            )
            .await??;
            anyhow::ensure!(
                matches!(delivery.outcome, ToolOutcome::Succeeded),
                "{delivery:?}"
            );
        }
        thread.close().await?;
        let recorded = history.0.lock().unwrap().clone();
        drop((thread, history, store));

        // No current tool, model or renderer is called during this replay read.
        let (programs, deliveries): (Vec<_>, Vec<_>) = recorded
            .iter()
            .flat_map(|export| export.effect.deliveries.iter())
            .filter(|delivery| {
                matches!(
                    delivery.tool_id.as_str(),
                    "run_code" | "view_image" | "show_files"
                )
            })
            .partition(|delivery| delivery.tool_id == "run_code");
        assert_eq!(programs.len(), 2);
        assert_eq!(deliveries.len(), 2);
        let view_program = programs
            .iter()
            .find(|program| program.call_id == "view")
            .unwrap();
        let show_program = programs
            .iter()
            .find(|program| program.call_id == "show")
            .unwrap();
        let viewed = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "view_image")
            .unwrap();
        let shown = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "show_files")
            .unwrap();
        // Each nested result retains the author's output. Only its Program delivers to the model.
        for (child, program) in [(viewed, view_program), (shown, show_program)] {
            assert!(matches!(
                &child.target,
                ToolDeliveryTarget::Nested { parent_call_id } if parent_call_id == &program.call_id
            ));
            assert!(matches!(child.outcome, ToolOutcome::Succeeded));
            assert!(child.delivered_context.is_empty());
        }
        let receipt = pl_tool::image::saved_view_image_receipt(viewed.output.details())?.unwrap();
        assert_eq!((receipt.model_width, receipt.model_height), (4, 2));
        assert_eq!(receipt.path, "capture.png");
        let reopened = FileResourceStore::new(resource_root);
        assert_eq!(
            reopened
                .read(receipt.original.clone(), Default::default())
                .await?
                .as_ref(),
            original.as_slice()
        );
        let (media, attachment) = viewed
            .output
            .content()
            .iter()
            .find_map(|content| match content {
                ContextContent::Media { payload } => pl_model::runtime::decode_attachment(payload)
                    .unwrap()
                    .map(|attachment| (content, attachment)),
                _ => None,
            })
            .expect("view_image retained the normalized attachment");
        assert!(view_program.delivered_context.contains(media));
        assert_ne!(receipt.original.id(), attachment.reference.id());
        let variant = reopened
            .read(attachment.reference.clone(), Default::default())
            .await?;
        let variant = image::load_from_memory(&variant)?;
        assert_eq!((variant.width(), variant.height()), (4, 2));
        let display =
            pl_tool::file_display::saved_file_display_receipt(shown.output.details())?.unwrap();
        assert_eq!(display.files.len(), 1);
        assert!(
            matches!(&display.files[0], pl_tool::file_display::FileDisplayResult::Ready {
            resource, modality: crate::AttachmentModality::Image,
            origin: pl_tool::file_display::FileDisplayOrigin::Archive, ..
        } if resource == &attachment.reference)
        );
        assert_eq!(display.caption.as_deref(), Some("delivered"));
        assert!(matches!(shown.output.content(), [
                ContextContent::Text { text }, ContextContent::Resource { reference }
            ] if text.as_ref() == "File display: 1 archived, 0 network previews, 0 deferred, 0 failed."
                && reference == &attachment.reference));
        assert!(
            show_program
                .delivered_context
                .iter()
                .any(|content| matches!(
                    content,
                    ContextContent::Resource { reference } if reference == &attachment.reference
                ))
        );
        Ok(())
    }
}
