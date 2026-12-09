use anyhow::{Context, Result};
use pl_studio_runtime::{
    AttachmentDomain, AttachmentStorage, ComposerAttachmentSource, CreateThreadRequest,
    NewThreadModelRoute, StudioPromptInput, ThreadWorkspaceMode,
    timeline::{ConversationEvent, TimelineItem, TimelinePatch},
};

use crate::support::{self, Environment};

#[tokio::test]
async fn native_submission_retains_locations_for_files_the_model_cannot_accept() -> Result<()> {
    let text = "describe attachment locations";
    let mut env = Environment::new(
        vec![support::prompt_step(
            text,
            0,
            support::text_reply("received", "attachment-location"),
        )],
        vec![],
    )
    .await?;
    let outcome = async {
        let original = env.home.join("source.pdf");
        let original_image = env.home.join("source.bmp");
        let body = b"%PDF-1.7\nfixture document";
        tokio::fs::write(&original, body).await?;
        image::DynamicImage::new_rgb8(3000, 2400).save(&original_image)?;
        assert!(tokio::fs::metadata(&original_image).await?.len() > 20 * 1024 * 1024);
        let response = env
            .runtime
            .create_thread_command(
                env.project.id.clone(),
                CreateThreadRequest {
                    title: Some("Attachment locations".into()),
                    input: StudioPromptInput {
                        input_id: format!("input-{text}"),
                        text: text.into(),
                        attachments: vec![
                            ComposerAttachmentSource::LocalFile {
                                path: original.clone(),
                                security_bookmark: None,
                            },
                            ComposerAttachmentSource::Bytes {
                                filename: "pasted.pdf".into(),
                                bytes: body.as_slice().into(),
                            },
                            ComposerAttachmentSource::LocalFile {
                                path: original_image.clone(),
                                security_bookmark: None,
                            },
                        ],
                    },
                    mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                    route: NewThreadModelRoute {
                        account_id: "root-fixture".into(),
                        model_id: support::MODEL.into(),
                        effort: None,
                    },
                    service_tier: None,
                    delegation_mode: None,
                    delegation_preference: None,
                    workspace_mode: ThreadWorkspaceMode::Local,
                },
                None,
            )
            .await?;
        let thread_id = response.thread.id;
        support::completed(&env, &thread_id, text).await?;
        let recorded = env
            .runtime
            .list_thread_attachment_records(thread_id.clone())
            .await?;
        assert_eq!(recorded.len(), 3);
        assert!(matches!(
            recorded[0].storage,
            AttachmentStorage::Location {
                domain: AttachmentDomain::Host,
                preview: None,
                ..
            }
        ));
        let AttachmentStorage::Location {
            preview: Some(preview),
            ..
        } = &recorded[2].storage
        else {
            anyhow::bail!("text-only model should keep an image location with a preview");
        };
        assert_eq!(recorded[2].media_type, "image/bmp");
        assert_eq!(preview.media_type, "image/jpeg");
        let feed = env.runtime.open_conversation_feed(&thread_id, 64).await?;
        let initial =
            tokio::time::timeout(support::integration_test_deadline()?, feed.next_event()).await;
        feed.close().await;
        let Some(ConversationEvent::Timeline(TimelinePatch::Reset { items, .. })) = initial? else {
            anyhow::bail!("expected the initial timeline");
        };
        let presentation = items
            .iter()
            .filter_map(|item| match item {
                TimelineItem::UserMessage { attachments, .. } => Some(attachments),
                _ => None,
            })
            .flatten()
            .find(|attachment| attachment["id"].as_str() == Some(recorded[2].id.as_str()))
            .context("image attachment in Native timeline")?;
        assert_eq!(presentation["storage"]["kind"], "location");
        assert_eq!(presentation["storage"]["hasPreview"], true);
        let request = env
            .root_provider
            .recorded()
            .into_iter()
            .find(|request| request.accepted && request.body.to_string().contains(text))
            .context("recorded model request")?;
        let wire = request.body.to_string();
        assert!(
            wire.contains("source.bmp"),
            "model must receive the image location"
        );
        assert!(
            !wire.contains("input_image"),
            "model request contains image bytes"
        );
        assert!(
            !wire.contains(&preview.resource_id),
            "preview leaked into model context"
        );

        let preview_bytes = env
            .runtime
            .read_thread_attachment(thread_id.clone(), recorded[2].id.clone())
            .await?;
        assert_eq!(preview.byte_size, preview_bytes.len() as u64);
        assert!(preview_bytes.len() <= 512 * 1024);
        let decoded =
            image::load_from_memory_with_format(&preview_bytes, image::ImageFormat::Jpeg)?;
        assert_eq!((decoded.width(), decoded.height()), (1280, 1024));
        assert!(matches!(
            recorded[1].storage,
            AttachmentStorage::Location {
                domain: AttachmentDomain::Workspace,
                ..
            }
        ));
        let uploads = env
            .repo
            .join(pl_tool::workspace::SessionFiles::new(&thread_id).uploads());
        let folders: Vec<_> = std::fs::read_dir(uploads)?.collect::<std::io::Result<_>>()?;
        assert_eq!(
            folders.len(),
            1,
            "only the in-memory occurrence needs materialization"
        );
        assert_eq!(
            tokio::fs::read(folders[0].path().join("pasted.pdf")).await?,
            body
        );
        assert_eq!(tokio::fs::read(&original).await?, body);
        let host = env
            .runtime
            .thread_attachment_location(thread_id.clone(), recorded[0].id.clone())
            .await?
            .context("Host Location")?;
        assert_eq!(host.domain, AttachmentDomain::Host);
        assert_eq!(
            host.local_path.as_deref(),
            tokio::fs::canonicalize(&original).await?.to_str()
        );
        let workspace = env
            .runtime
            .thread_attachment_location(thread_id.clone(), recorded[1].id.clone())
            .await?
            .context("Workspace Location")?;
        assert_eq!(workspace.domain, AttachmentDomain::Workspace);
        assert_eq!(
            workspace.local_path.as_deref(),
            tokio::fs::canonicalize(folders[0].path().join("pasted.pdf"))
                .await?
                .to_str()
        );
        assert!(
            env.runtime
                .thread_attachment_location(thread_id.clone(), "foreign-attachment".into())
                .await
                .is_err()
        );
        let error = env
            .runtime
            .read_thread_attachment(thread_id.clone(), recorded[0].id.clone())
            .await
            .expect_err("location without a preview must refuse byte reads");
        assert!(
            error.to_string().contains("位置附件没有归档预览"),
            "{error:#}"
        );
        tokio::fs::remove_file(original).await?;
        tokio::fs::remove_file(original_image).await?;
        env.restart()
            .await
            .context("recover with a location whose file was removed")?;
        let unavailable = env
            .runtime
            .thread_attachment_location(thread_id.clone(), recorded[0].id.clone())
            .await?
            .context("unavailable Location still has a display projection")?;
        assert_eq!(unavailable.display_path, host.display_path);
        assert_eq!(unavailable.local_path, None);
        assert_eq!(
            env.runtime
                .list_thread_attachment_records(thread_id.clone())
                .await?,
            recorded
        );
        assert_eq!(
            env.runtime
                .read_thread_attachment(thread_id.clone(), recorded[2].id.clone())
                .await?,
            preview_bytes
        );

        let session = support::saved(&env.home, &thread_id).await?.root;
        let catalog = session.join("attachments.toml");
        let metadata = tokio::fs::read_to_string(&catalog).await?;
        for path in [
            "../outside.png".into(),
            format!("pl.studio.resource:{}", "0".repeat(64)),
        ] {
            let tampered = metadata.replace(&preview.resource_id, &path);
            assert_ne!(tampered, metadata);
            tokio::fs::write(&catalog, tampered).await?;
            assert!(
                env.runtime
                    .read_thread_attachment(thread_id.clone(), recorded[2].id.clone())
                    .await
                    .is_err()
            );
        }
        tokio::fs::write(&catalog, metadata).await?;
        let key = preview
            .resource_id
            .strip_prefix(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
            .context("resource prefix")?;
        tokio::fs::write(
            session.join("resources").join(key),
            vec![0_u8; preview_bytes.len() - 1],
        )
        .await?;
        assert!(
            env.runtime
                .read_thread_attachment(thread_id, recorded[2].id.clone())
                .await
                .is_err()
        );
        Ok(())
    }
    .await;
    env.finish(outcome).await
}
