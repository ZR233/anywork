use anyhow::{Context, Result};
use pl_studio_runtime::{
    AttachmentDomain, AttachmentStorage, ComposerAttachmentSource, CreateThreadRequest,
    NewThreadModelRoute, StudioPromptInput, ThreadWorkspaceMode,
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
        let body = b"%PDF-1.7\nfixture document";
        tokio::fs::write(&original, body).await?;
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
        assert_eq!(recorded.len(), 2);
        assert!(matches!(
            recorded[0].storage,
            AttachmentStorage::Location {
                domain: AttachmentDomain::Host,
                ..
            }
        ));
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
        assert!(
            env.runtime
                .read_thread_attachment(thread_id.clone(), recorded[0].id.clone())
                .await
                .is_err()
        );
        tokio::fs::remove_file(original).await?;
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
                .list_thread_attachment_records(thread_id)
                .await?,
            recorded
        );
        Ok(())
    }
    .await;
    env.finish(outcome).await
}
