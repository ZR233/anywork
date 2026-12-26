use std::time::Duration;

use anyhow::{Context, Result};
use tokio::time::timeout;

use crate::{
    ComposerAttachmentSource, StudioPromptInput, StudioRuntime, StudioSubmitPromptRequest,
    studio::runtime::thread_service::test_support,
};

const DEADLINE: Duration = Duration::from_secs(10);

fn submission(thread_id: &str, id: &str, with_attachment: bool) -> StudioSubmitPromptRequest {
    let attachments = if with_attachment {
        vec![ComposerAttachmentSource::Bytes {
            filename: "document.pdf".into(),
            bytes: b"%PDF-1.7\nfixture".as_slice().into(),
        }]
    } else {
        Vec::new()
    };
    StudioSubmitPromptRequest {
        thread_id: thread_id.to_owned(),
        input: StudioPromptInput {
            session_references: Vec::new(),
            input_id: id.into(),
            text: id.into(),
            attachments,
        },
        options: Default::default(),
    }
}

#[tokio::test]
async fn native_model_preparation_allows_other_admission_and_rejects_a_stale_route() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("studio");
    let _provider = test_support::configure(&home).await?;
    let repository = temporary.path().join("workspace");
    tokio::fs::create_dir(&repository).await?;
    let runtime = StudioRuntime::initialize(test_support::options(&home)).await?;
    let outcome = async {
        let project = runtime.open_project(&repository).await?;
        let a = runtime.create_thread(&project.id, "A").await?.id;
        let b = runtime.create_thread(&project.id, "B").await?.id;
        let owner = runtime.ensure_thread_owner(&a).await?;
        let before =
            crate::studio::model_route::saved(&owner.snapshot())?.context("saved route")?;
        let (reached, release) = runtime
            .session_commands
            .thread_factory
            .model_preparation_pause
            .arm(&a);
        let prompt = runtime
            .sessions()
            .submit_prompt(submission(&a, "stale-route", true));
        let overlap = async {
            timeout(DEADLINE, reached).await??;
            let accepted = timeout(
                DEADLINE,
                runtime
                    .sessions()
                    .submit_prompt(submission(&b, "independent-prompt", false)),
            )
            .await??;
            assert_eq!(accepted.thread_id, b);
            let route = before.route.model;
            timeout(
                DEADLINE,
                runtime.save_thread_model_route(
                    &a,
                    crate::SetThreadModelRouteRequest {
                        operation_id: "update-route".into(),
                        expected_model_route_revision: before.revision,
                        account_id: route.account_id.into_string(),
                        model_id: route.model_id,
                        effort: route.effort.map(|effort| effort.as_str().to_owned()),
                        service_tier: before.route.service_tier,
                    },
                ),
            )
            .await??;
            release.send(()).expect("publication still paused");
            Ok::<_, anyhow::Error>(())
        };
        let (prompt, overlap) = tokio::join!(prompt, overlap);
        overlap?;
        let error = prompt.err().context("stale prompt was admitted")?;
        assert!(matches!(
            error.downcast_ref::<crate::ConfigRuntimeError>(),
            Some(crate::ConfigRuntimeError::StaleRevision { .. })
        ));
        assert!(owner.snapshot().inputs.is_empty());
        assert!(runtime.store.list_thread_attachments(&a).await?.is_empty());
        Ok(())
    }
    .await;
    runtime.shutdown_runtime().await?;
    outcome
}

#[tokio::test]
async fn native_catalog_write_allows_other_admission_and_shutdown_then_rolls_back() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("studio");
    let _provider = test_support::configure(&home).await?;
    let repository = temporary.path().join("workspace");
    tokio::fs::create_dir(&repository).await?;
    let runtime = StudioRuntime::initialize(test_support::options(&home)).await?;
    let project = runtime.open_project(&repository).await?;
    let a = runtime.create_thread(&project.id, "A").await?.id;
    let b = runtime.create_thread(&project.id, "B").await?.id;
    let a_owner = runtime.ensure_thread_owner(&a).await?;
    let b_owner = runtime.ensure_thread_owner(&b).await?;
    let (reached, release) = runtime.store.pause_attachment_write(&a);
    let prompt = runtime
        .sessions()
        .submit_prompt(submission(&a, "closing-prompt", true));
    let overlap = async {
        timeout(DEADLINE, reached).await??;
        // Studio can replay an authoritative resident input body. Once consumed, Core keeps
        // only a digest of the materialized input, not the original attachment source request.
        // Hold Turn admission (not input admission) to test replay without racing consumption.
        let hold = b_owner.hold_turn_admission().await?;
        let accepted = timeout(
            DEADLINE,
            runtime
                .sessions()
                .submit_prompt(submission(&b, "independent-attachment", true)),
        )
        .await??;
        assert_eq!(accepted.thread_id, b);
        assert_eq!(runtime.store.list_thread_attachments(&b).await?.len(), 1);
        assert!(b_owner.snapshot().inputs.iter().any(|record| {
            record.input.id == accepted.input_id
                && record.state == any_agent::thread::input::InputState::Pending
        }));
        let replay = timeout(
            DEADLINE,
            runtime
                .sessions()
                .submit_prompt(submission(&b, "independent-attachment", true)),
        )
        .await??;
        assert_eq!(
            replay, accepted,
            "replay must return the original acceptance"
        );
        let mut conflicting = submission(&b, "independent-attachment", true);
        conflicting.input.text.push_str(" changed");
        let conflict = timeout(DEADLINE, runtime.sessions().submit_prompt(conflicting))
            .await?
            .err()
            .context("changed input reused an accepted identity")?;
        assert!(conflict.to_string().contains("input identity conflicts"));
        assert_eq!(runtime.store.list_thread_attachments(&b).await?.len(), 1);
        drop(hold);
        let close = runtime.shutdown_runtime();
        let release_after_b_closes = async {
            timeout(DEADLINE, async {
                let mut snapshots = b_owner.subscribe();
                while let Some(snapshot) = snapshots.next().await {
                    if snapshot.lifecycle == any_agent::thread::ThreadLifecycle::Closed {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
                anyhow::bail!("B closed its snapshot stream without publishing Closed")
            })
            .await??;
            assert!(runtime.sessions().shutdown_committed());
            release.send(()).expect("catalog transaction still paused");
            Ok::<_, anyhow::Error>(())
        };
        let (closed, released) = tokio::join!(close, release_after_b_closes);
        released?;
        closed?;
        Ok::<_, anyhow::Error>(())
    };
    let (prompt, overlap) = tokio::join!(prompt, overlap);
    overlap?;
    assert!(prompt.is_err(), "shutdown must reject the paused input");
    assert!(a_owner.snapshot().inputs.is_empty());
    assert!(runtime.store.list_thread_attachments(&a).await?.is_empty());
    let uploads = runtime.store.session_attachment_uploads_dir(&a)?;
    assert!(
        tokio::fs::read_dir(uploads)
            .await?
            .next_entry()
            .await?
            .is_none()
    );
    Ok(())
}
