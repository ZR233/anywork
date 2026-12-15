// Original cross-owner tests retained from storage/coordinator.rs for the consolidated test rebase.
    use super::*;

    #[tokio::test]
    #[cfg(feature = "current-migration")]
    async fn tool_result_current_migration_orders_registration_behind_the_same_admission()
    -> Result<()> {
        use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};
        let temp = tempfile::tempdir()?;
        let path = temp
            .path()
            .join(crate::agent_host::current_file::CURRENT_FILE_NAME);
        let id = "current-admission";
        let coordinator = ThreadPersistenceCoordinator::default();
        let mut legacy = serde_json::to_value(ThreadCurrent::new(id.into(), RuntimeEpoch::new()))?;
        legacy["schemaVersion"] = 1.into();
        let legacy = serde_json::to_vec_pretty(&legacy)?;
        std::fs::write(&path, &legacy)?;

        let admission = coordinator.0.current_admission.lock().await;
        {
            let mut cancelled = std::pin::pin!(
                coordinator.upgrade_current_for_recovery(id, temp.path().to_owned())
            );
            assert!(futures::poll!(&mut cancelled).is_pending());
        }
        assert_eq!(std::fs::read(&path)?, legacy);
        let mut migration =
            std::pin::pin!(coordinator.upgrade_current_for_recovery(id, temp.path().to_owned()));
        assert!(futures::poll!(&mut migration).is_pending());
        let mut registration = std::pin::pin!(async {
            let writer = coordinator
                .current_writer(id, temp.path().to_owned())
                .await?;
            ThreadCurrent::from_json(&std::fs::read(&path)?, id)?;
            Ok::<_, anyhow::Error>(writer)
        });
        assert!(futures::poll!(&mut registration).is_pending());
        drop(admission);
        let (migrated, registered) = tokio::join!(migration, registration);
        migrated?;
        let writer = registered?;
        assert_eq!(writer.directory(), dunce::canonicalize(temp.path())?);
        assert_eq!(
            std::fs::read(
                temp.path()
                    .join("migration-backups/current-tool-result-v1/current.original.json")
            )?,
            legacy
        );
        Ok(())
    }

    #[tokio::test]
    async fn tool_result_current_publication_keeps_admission_after_join_waiter_is_cancelled()
    -> Result<()> {
        let coordinator = ThreadPersistenceCoordinator::default();
        let temp = tempfile::tempdir()?;
        let published = temp.path().join("publication-complete");
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let admission = coordinator.0.current_admission.clone().lock_owned().await;
        let waiter = tokio::spawn(publish_current_upgrade(admission, {
            let published = published.clone();
            move || {
                entered
                    .send(())
                    .map_err(|_| anyhow::anyhow!("missing publication observer"))?;
                blocked.recv()?;
                std::fs::write(&published, b"completed")?;
                Ok(())
            }
        }));
        tokio::time::timeout(std::time::Duration::from_secs(5), started).await??;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert!(coordinator.0.current_admission.try_lock().is_err());
        assert!(!published.exists());

        let registration = coordinator.current_writer("after-cancellation", temp.path().to_owned());
        release.send(())?;
        let _writer =
            tokio::time::timeout(std::time::Duration::from_secs(5), registration).await??;
        assert_eq!(std::fs::read(published)?, b"completed");
        Ok(())
    }

    #[tokio::test]
    async fn sealed_deletion_retires_only_delivery_whose_writers_joined() -> Result<()> {
        let coordinator = ThreadPersistenceCoordinator::default();
        let deleting = coordinator.claim("deleting", 1)?;
        let another = coordinator.claim("untouched", 2)?;
        let pending = || ThreadPersistenceReport {
            error: None,
            ..history_report()
        };
        coordinator.report("deleting", 1, pending());
        coordinator.report("untouched", 2, pending());
        let deleted_channel = deleting.channel.clone();
        drop(deleting);
        coordinator.acknowledge_deleted_history_stop("deleting");
        assert!(
            coordinator
                .snapshot()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("deleting"))
        );
        assert!(coordinator.snapshot().pending_commits > 1);

        deleted_channel.stop_and_join_for_deletion().await?;
        coordinator.acknowledge_deleted_history_stop("deleting");
        assert!(coordinator.snapshot().error.is_none());
        let rows = coordinator.snapshot().threads;
        assert!(
            rows.iter()
                .any(|row| row.thread_id == "untouched" && row.pending_operations > 0)
        );
        assert!(
            rows.iter()
                .all(|row| row.thread_id != "deleting" || row.pending_operations == 0)
        );
        drop(another);
        Ok(())
    }

    fn history_report() -> ThreadPersistenceReport {
        ThreadPersistenceReport {
            pending: Some(PendingSequenceRange { first: 3, last: 3 }),
            error: Some("retained failure".into()),
            metrics: ThreadPersistenceMetrics {
                fault_generation: 4,
                history_admitted_sequence: 3,
                history_durable_sequence: 2,
                pending_operations: 1,
                pending_bytes: 17,
                ..Default::default()
            },
        }
    }

    #[test]
    fn continuous_ranges_and_oldest_age_aggregate_without_sequence_vectors() -> Result<()> {
        let coordinator = ThreadPersistenceCoordinator::default();
        let _first = coordinator.claim("range-first", 1)?;
        let _second = coordinator.claim("range-second", 2)?;
        let mut first = history_report();
        first.pending = Some(PendingSequenceRange { first: 3, last: 5 });
        first.metrics.pending_operations = 3;
        let now = crate::studio::unix_seconds();
        first.metrics.oldest_pending_at = Some(now - 4);
        coordinator.report("range-first", 1, first);
        let mut second = history_report();
        second.pending = Some(PendingSequenceRange {
            first: 10,
            last: 11,
        });
        second.metrics.pending_operations = 2;
        second.metrics.oldest_pending_at = Some(now - 9);
        coordinator.report("range-second", 2, second);

        let snapshot = coordinator.snapshot();
        assert_eq!(snapshot.pending_commits, 5);
        assert_eq!(snapshot.oldest_pending_revision, Some(3));
        assert!(snapshot.oldest_pending_age_millis.unwrap() >= 9000);
        for (thread_id, owner) in [("range-first", 1), ("range-second", 2)] {
            coordinator.report(
                thread_id,
                owner,
                ThreadPersistenceReport {
                    pending: None,
                    error: None,
                    metrics: ThreadPersistenceMetrics::default(),
                },
            );
        }
        Ok(())
    }

    #[test]
    fn checkpoint_recovery_is_isolated_to_its_coordinator() {
        let owner = ThreadPersistenceCoordinator::default();
        let other = ThreadPersistenceCoordinator::default();
        owner.record_checkpoint_recovery("thread-a", "recovered from prev".into());

        let snapshot = owner.snapshot();
        let row = snapshot
            .threads
            .iter()
            .find(|thread| thread.thread_id == "thread-a")
            .expect("recovery thread");
        assert_eq!(row.last_error.as_deref(), Some("recovered from prev"));
        assert!(
            snapshot.error.is_none(),
            "fallback must not block process drain"
        );
        assert!(
            other
                .snapshot()
                .threads
                .iter()
                .all(|thread| thread.thread_id != "thread-a")
        );

        owner.clear_checkpoint_recovery("thread-a");
        assert!(
            owner
                .snapshot()
                .threads
                .iter()
                .all(|thread| thread.thread_id != "thread-a")
        );
    }

    #[tokio::test]
    async fn calls_admission_is_visible_without_a_history_report_or_read_feedback() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let calls = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
        let coordinator = ThreadPersistenceCoordinator::default();
        let owner = coordinator.claim("joint-report", 7)?;
        coordinator.report("joint-report", 7, history_report());
        let history = coordinator.subscribe();
        let mut calls_signal = calls.subscribe_queue();
        let first = coordinator.queue_state(&calls);
        assert_eq!(first.queue.pending_operations, 1);

        calls.seed_fixture_usage(super::pl_studio_statistics::ledger::calls::SessionUsageProjection {
            root_thread_id: "joint-report".into(),
            thread_id: "joint-report".into(),
            revision: 1,
            has_unpriced_usage: false,
            has_incomplete_usage: false,
            purpose_costs: vec![],
        })?;
        calls_signal.changed().await?;
        let queued = coordinator.queue_state(&calls);
        assert!(queued.revision > first.revision);
        assert_eq!(queued.queue.pending_operations, 2);
        assert!(queued.queue.pending_bytes > first.queue.pending_bytes);
        assert_eq!(queued.queue.threads.len(), 1);
        assert_eq!(queued.queue.threads[0].history_admitted_sequence, Some(3));
        assert_eq!(queued.queue.threads[0].history_durable_sequence, Some(2));
        assert!(!history.has_changed()?);
        assert!(!calls_signal.has_changed()?);

        calls.mark_statistics_gap();
        calls_signal.changed().await?;
        assert!(coordinator.queue_state(&calls).queue.statistics_gap);
        assert!(!history.has_changed()?);
        drop(owner);
        calls.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn unchanged_successor_report_can_adopt_a_newly_stopped_predecessor() -> Result<()> {
        let coordinator = ThreadPersistenceCoordinator::default();
        let predecessor = coordinator.claim("failed", 1)?;
        coordinator.report("failed", 1, history_report());
        let successor = coordinator.claim("failed", 2)?;
        let durable = || ThreadPersistenceReport {
            pending: None,
            error: None,
            metrics: ThreadPersistenceMetrics {
                history_admitted_sequence: 3,
                history_durable_sequence: 3,
                ..Default::default()
            },
        };
        coordinator.report("failed", 2, durable());
        drop(predecessor);
        assert!(coordinator.wait_for_drain().await.is_err());

        // The material is identical for the successor but settles the newly stopped owner.
        coordinator.report("failed", 2, durable());
        assert!(coordinator.progress().error.is_none());
        coordinator.wait_for_drain().await?;
        drop(successor);
        Ok(())
    }

    #[test]
    fn a_replacement_claim_survives_a_predecessors_release() -> Result<()> {
        let coordinator = ThreadPersistenceCoordinator::default();
        let predecessor = coordinator.claim("overlap", 1)?;
        let released = coordinator
            .unregister("overlap", 1)
            .context("predecessor released")?;
        let replacement = coordinator.claim("overlap", 2)?;
        assert!(!Arc::ptr_eq(&predecessor.channel, &replacement.channel));
        coordinator.finish_release("overlap", released);
        assert!(Arc::ptr_eq(
            &replacement.channel,
            &coordinator.history_channel("overlap")
        ));
        assert!(replacement.channel.subscribe().borrow().fault.is_none());
        Ok(())
    }
