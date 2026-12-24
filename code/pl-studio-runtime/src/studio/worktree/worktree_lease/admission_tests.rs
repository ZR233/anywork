use super::test_support::prepared_child_lease;
use super::*;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

#[tokio::test]
async fn poisoned_owner_releases_receipts_and_keeps_retirement_sealed() -> Result<()> {
    let store = StudioStore::open_memory().await?;
    let writer = ThreadWriteBehindWriter::new(store.product().clone());
    let owner = WorktreeLeaseOwner::new(writer.clone());
    let endpoint = WorkspaceEndpoint::Ssh {
        host: "remote.invalid".into(),
        port: 22,
        username: "worker".into(),
    };
    let identity = WorkspaceIdentity::canonical(endpoint.clone(), "/repo/checkout".into())?;
    let creating = owner.creation_guard("child");
    let usage = owner.reserve_workspace("child", endpoint.clone())?;
    owner.assign_workspace(&usage, identity.clone())?;
    let seal =
        owner.try_seal_workspace("root", identity.clone(), &BTreeSet::from(["child".into()]))?;

    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _state = owner.state.lock().unwrap();
            panic!("simulate a panicking holder without changing its admitted state");
        }))
        .is_err()
    );
    drop(creating);
    drop(usage);
    assert!(!owner.is_creating("child"));
    owner.ensure_thread_workspace_idle("child")?;
    seal.durable()?;

    let next = owner.reserve_workspace("next", endpoint)?;
    let rejected = owner.assign_workspace(&next, identity.clone()).unwrap_err();
    assert!(rejected.to_string().contains("sealed for retirement"));
    owner.release_workspace_seal("root", &identity)?;
    owner.assign_workspace(&next, identity)?;
    drop(next);
    owner.ensure_thread_workspace_idle("next")?;
    writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn restored_ssh_cleanup_authority_requires_the_saved_endpoint_and_an_idle_workspace()
-> Result<()> {
    for has_binding in [true, false] {
        let temp = tempfile::tempdir()?;
        let database = temp.path().join("data/studio.sqlite");
        let store = StudioStore::open(&database).await?;
        // The restore below reopens an existing installation, which requires both databases.
        let paths = crate::studio::paths::StudioPaths::from_home(temp.path().to_owned());
        pl_studio_statistics::ledger::calls::CallsStore::prepare(&paths.calls_database())
            .await?
            .close()
            .await?;
        let mut active = prepared_child_lease(Path::new("/repository"), "cold-ssh-child");
        active.repository_root = "/repository".into();
        active.path = "/repository/.anywork/worktrees/root/cold-ssh-child".into();
        active.ssh_alias = Some("original-alias".into());
        let identity = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Ssh {
                host: "original.example".into(),
                port: 22,
                username: "fixture".into(),
            },
            active.path.clone(),
        )?;
        if has_binding {
            store
                .bind_workspace_identity(&active.owner_thread_id, &identity)
                .await?;
        }
        let old_writer = ThreadWriteBehindWriter::new(store.product().clone());
        let old_owner = WorktreeLeaseOwner::new(old_writer.clone());
        old_owner.record_durable(active.clone()).await?;
        active.transition(WorktreeLeaseState::Active);
        old_owner.record_durable(active.clone()).await?;
        old_writer.shutdown().await?;
        drop(old_owner);
        drop(store);

        let store = StudioStore::open(&database).await?;
        let writer = ThreadWriteBehindWriter::new(store.product().clone());
        let owner = WorktreeLeaseOwner::new(writer.clone());
        owner.restore(&store, load_leases(&store).await?).await?;
        assert_eq!(writer.admitted_ticket(), 0, "restore must not write leases");
        // A startup cleanup can still be running when another project on this host resumes.
        let other = WorkspaceIdentity::canonical(
            identity.endpoint.clone(),
            "/other/worktrees/retiring".into(),
        )?;
        let cleanup = owner.begin_workspace_cleanup("retiring", &other, None)?;
        let resume = owner.reserve_workspace(&active.owner_thread_id, identity.endpoint.clone());
        let Err(blocked) = owner.reserve_workspace("new", identity.endpoint.clone()) else {
            panic!("unresolved workspace must wait for removal");
        };
        let failure = crate::session::ThreadAssemblyError::ActivationFailed(std::sync::Arc::new(
            crate::studio::StudioThreadFactory::workspace_usage_error(blocked),
        ));
        let mapped = crate::error_mapping::studio_error_from_anyhow(failure.into());
        assert_eq!(mapped.code, crate::StudioErrorCode::Busy);
        assert!(mapped.retryable);
        assert!(!mapped.message.contains("retiring"));
        drop(cleanup);
        if has_binding {
            let usage = resume?;
            assert!(owner.assign_workspace(&usage, other.clone()).is_err());
            owner.assign_workspace(&usage, identity.clone())?;
            assert!(
                owner
                    .begin_workspace_cleanup(&active.owner_thread_id, &identity, None)
                    .is_err()
            );
        } else {
            assert!(
                resume.is_err(),
                "an SSH alias alone cannot narrow the reservation"
            );
        }
        if has_binding {
            let borrower = owner.reserve_workspace("borrower", identity.endpoint.clone())?;
            owner.assign_workspace(&borrower, identity.clone())?;
            assert!(
                owner
                    .begin_workspace_cleanup(&active.owner_thread_id, &identity, None)
                    .is_err(),
                "saved identity must not bypass a live borrower"
            );
            drop(borrower);
            let changed = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Ssh {
                    host: "replacement.example".into(),
                    port: 22,
                    username: "fixture".into(),
                },
                identity.root.clone(),
            )?;
            assert!(
                owner
                    .begin_workspace_cleanup(&active.owner_thread_id, &changed, None)
                    .is_err(),
                "the same path on a different endpoint is not deletion authority"
            );
            // No execution owner or SSH connection is needed to recover cleanup authority.
            let removal =
                owner.begin_workspace_cleanup(&active.owner_thread_id, &identity, None)?;
            assert!(
                owner
                    .reserve_workspace(&active.owner_thread_id, identity.endpoint.clone())
                    .is_err()
            );
            drop(removal);
            owner
                .begin_workspace_cleanup(&active.owner_thread_id, &identity, None)?
                .complete();
        } else {
            assert!(
                owner
                    .begin_workspace_cleanup(&active.owner_thread_id, &identity, None)
                    .is_err(),
                "an old alias without a saved endpoint must remain protected"
            );
        }
        writer.shutdown().await?;
    }
    Ok(())
}
