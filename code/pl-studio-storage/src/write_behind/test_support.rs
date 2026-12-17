//! Real SQLite writer fixtures with a controlled pause between commit and ticket ACK.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::sync::oneshot;

use super::super::{
    queue::{PendingBatch, StudioMutation},
    worker::{BatchCommit, BatchError},
};
use super::{SqliteBatchCommit, ThreadWriteBehindWriter, supervise_writer};
use crate::studio_store::StudioStorage;
use crate::worktree_lease::WorktreeLeaseState;

/// Commits per batch; the admission tests size their fixtures against this boundary.
pub const MAX_BATCH_COMMITS: usize = super::super::queue::MAX_BATCH_COMMITS;

struct LeaseAckGate {
    owner_thread_id: String,
    state: WorktreeLeaseState,
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

#[derive(Clone, Default)]
pub struct LeaseAcks(Arc<Mutex<Option<LeaseAckGate>>>);

impl LeaseAcks {
    pub fn arm(
        &self,
        owner_thread_id: &str,
        state: WorktreeLeaseState,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, released) = oneshot::channel();
        assert!(
            self.0
                .lock()
                .unwrap()
                .replace(LeaseAckGate {
                    owner_thread_id: owner_thread_id.to_owned(),
                    state,
                    entered,
                    release: released,
                })
                .is_none()
        );
        (waiting, release)
    }
}

impl BatchCommit for LeaseAcks {
    async fn commit(&self, store: &StudioStorage, batch: &PendingBatch) -> Result<(), BatchError> {
        SqliteBatchCommit.commit(store, batch).await?;
        let gate = {
            let mut armed = self.0.lock().unwrap();
            if armed.as_ref().is_some_and(|gate| {
                batch.entries.iter().any(|entry| {
                    matches!(entry.mutation.as_ref(), StudioMutation::WorktreeLease(lease)
                    if lease.owner_thread_id == gate.owner_thread_id && lease.state == gate.state)
                })
            }) {
                armed.take()
            } else {
                None
            }
        };
        if let Some(gate) = gate {
            gate.entered
                .send(())
                .expect("test waits for the SQL commit");
            gate.release
                .await
                .expect("test releases ticket acknowledgement");
        }
        Ok(())
    }
}

pub fn writer_with_lease_ack_gate(store: StudioStorage) -> (ThreadWriteBehindWriter, LeaseAcks) {
    let writer = ThreadWriteBehindWriter::new(store);
    let lease_acks = LeaseAcks::default();
    *writer.task.lock().unwrap() = Some(tokio::spawn(supervise_writer(
        writer.shared.clone(),
        writer.pending_commits.clone(),
        lease_acks.clone(),
    )));
    (writer, lease_acks)
}

/// Wait for the actual receipt across retry, even while the prior Blocked state is visible.
pub async fn wait_for_durable_ticket(writer: &ThreadWriteBehindWriter, target: u64) -> Result<()> {
    let mut durable = writer.shared.durable_ticket.subscribe();
    let _request = writer.request_flush();
    tokio::time::timeout(
        Duration::from_secs(5),
        durable.wait_for(|ticket| *ticket >= target),
    )
    .await?
    .context("writer durability channel closed")?;
    Ok(())
}

#[cfg(test)]
mod write_target_tests {
    use super::*;
    use crate::{
        coordinator::ThreadPersistenceCoordinator,
        current_file::LegacyCurrentCodec,
        studio_store::{StorageDocumentCodecs, schema::LegacyAgentCloseUpgrade},
        worktree_lease::{WorktreeLease, WorktreeLeaseOwnerKind},
    };

    struct FreshDatabase;

    impl LegacyAgentCloseUpgrade for FreshDatabase {
        async fn upgrade(_: &impl sea_orm::ConnectionTrait) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn directory_write_target_does_not_wait_for_a_later_lease_receipt() -> Result<()> {
        let store = StudioStorage::open_memory::<FreshDatabase>(
            StorageDocumentCodecs {
                catalog: |_, _| anyhow::bail!("fresh test database has no catalog"),
                settings: |_, _| anyhow::bail!("fresh test database has no settings"),
                workspaces: |_, _| anyhow::bail!("fresh test database has no workspaces"),
            },
            ThreadPersistenceCoordinator::new(
                |path| Ok(path.to_string_lossy().into_owned()),
                LegacyCurrentCodec {
                    schema_version: |_| anyhow::bail!("unexpected legacy Current"),
                    recognizes: |_| false,
                    decode: |_, _, _| anyhow::bail!("unexpected legacy Current"),
                },
            ),
        )
        .await?;
        let (writer, acks) = writer_with_lease_ack_gate(store.clone());
        let lease = |id: &str| WorktreeLease {
            git_phase: crate::worktree_lease::LeaseGitPhase::CreateRequested,
            revision: 1,
            state: WorktreeLeaseState::Prepared,
            owner_kind: WorktreeLeaseOwnerKind::Child,
            owner_thread_id: id.into(),
            root_thread_id: "root".into(),
            workspace_id: "workspace".into(),
            ssh_alias: None,
            repository_root: "/repo".into(),
            path: format!("/worktrees/{id}"),
            base_commit: "a".repeat(40),
            base_ref: None,
            head_commit: None,
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: crate::worktree_lease::WorktreeMigrationState::None,
            legacy_path: None,
        };
        let (tail_committed, release_tail) = acks.arm("tail", WorktreeLeaseState::Prepared);
        let prefix = writer.record_worktree_lease_target(lease("prefix"));
        let tail = writer.record_worktree_lease_target(lease("tail"));
        let other = ThreadWriteBehindWriter::new(store.clone());
        assert!(matches!(
            other.flush_write_target(&prefix).await,
            Err(crate::write_behind::DirectoryWriteError::WrongOwner)
        ));

        let waiting = tokio::spawn({
            let tail = tail.clone();
            let writer = writer.clone();
            async move { writer.flush_write_target(&tail).await }
        });
        let limit = Duration::from_secs(5);
        let prefix_saved =
            tokio::time::timeout(limit, writer.flush_write_target(&prefix)).await??;
        assert_eq!(prefix_saved.through_ticket, 1);
        tokio::time::timeout(limit, tail_committed).await??;
        assert_eq!(
            writer.saved_watermark(),
            1,
            "the tail transaction committed but is not acknowledged"
        );
        let rows = store
            .load_worktree_leases::<WorktreeLease>(Ok, |_| Ok(()))
            .await?;
        assert_eq!(
            rows.iter()
                .map(|row| row.owner_thread_id.as_str())
                .collect::<Vec<_>>(),
            ["prefix", "tail"]
        );
        let mut shutdown = std::pin::pin!(writer.shutdown());
        assert!(futures::poll!(&mut shutdown).is_pending());
        let mut flush = std::pin::pin!(writer.flush_through(tail.ticket()));
        let before_ack = futures::poll!(&mut flush);
        release_tail
            .send(())
            .map_err(|()| anyhow::anyhow!("tail gate closed"))?;
        assert_eq!(
            tokio::time::timeout(limit, waiting).await???.through_ticket,
            2
        );
        assert!(before_ack.is_pending(), "{before_ack:?}");
        shutdown.await?;
        flush.await?;
        assert_eq!(writer.flush_write_target(&prefix).await?, prefix_saved);
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }
}
