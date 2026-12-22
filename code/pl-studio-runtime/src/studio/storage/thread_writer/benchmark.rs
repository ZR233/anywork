//! Minimal benchmark assembly around the real reliable writer and live projection.
//! No test module, substitute saver, or accounting reducer is compiled into this fixture.

use super::*;
use any_agent::thread::{HistoryExport, ThreadSnapshot};
use pl_studio_session::thread_projection::LiveProjection;
use pl_studio_statistics::ledger::calls::CallsStore;
use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectDirectoryRecord};
use std::{path::Path, time::Duration};

struct ActiveThread {
    sink: ThreadStorageSink,
    projection: LiveProjection,
    sequence: u64,
}

pub(crate) struct WriterFixture {
    store: StudioStore,
    calls: CallsStore,
    bus: pl_bus::Bus,
    threads: Vec<ActiveThread>,
}

impl WriterFixture {
    pub(crate) async fn open(root: &Path, active_threads: usize) -> Result<Self> {
        ensure!(
            active_threads > 0,
            "a benchmark writer needs an active Thread"
        );
        let store = StudioStore::open(root.join("data/studio.sqlite")).await?;
        let bus = pl_bus::Bus::new();
        let calls =
            CallsStore::prepare_with_bus(&store.product().paths().calls_database(), bus.clone())
                .await?;
        calls.start().await;
        let mut fixture = Self {
            store,
            calls,
            bus,
            threads: Vec::new(),
        };
        let setup = async {
            let project_root = root.join("project");
            tokio::fs::create_dir_all(&project_root).await?;
            let mut delta = DirectoryDelta::upsert_project(ProjectDirectoryRecord {
                id: "bench-project".into(),
                kind: crate::WorkspaceKind::Project,
                name: "Statistics benchmark".into(),
                path: project_root.to_string_lossy().into_owned(),
                ssh_alias: None,
                created_at: 1,
                updated_at: 1,
                last_opened_at: None,
                closed: false,
            });
            let threads: Vec<_> = (0..active_threads)
                .map(|index| {
                    let id = format!("bench-thread-{index:04}");
                    let mut thread = crate::Thread::placeholder(&id);
                    thread.workspace_id = "bench-project".into();
                    thread.agent_path = id.clone();
                    thread.root_thread_id = id;
                    thread
                })
                .collect();
            for thread in &threads {
                let (session, agent) = crate::studio::records::directory_facts_from_thread(thread);
                if let Some(session) = session {
                    delta.session_upserts.push(session);
                }
                delta.agent_upserts.push(agent);
            }
            fixture
                .store
                .product()
                .persist_directory_summaries(&delta)
                .await?;
            for thread in threads {
                let sink = ThreadStorageSink::new(fixture.store.clone(), thread.clone()).await?;
                let mut projection = LiveProjection::new();
                projection.bind_execution(
                    any_agent::thread::current::RuntimeEpoch::new(),
                    fixture
                        .store
                        .history(&thread.id)
                        .await?
                        .database_id()
                        .to_owned(),
                )?;
                fixture.threads.push(ActiveThread {
                    sink,
                    projection,
                    sequence: 0,
                });
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = setup {
            let cleanup = fixture.close().await;
            return Err(error.context(format!("benchmark writer setup cleanup: {cleanup:?}")));
        }
        Ok(fixture)
    }

    pub(crate) fn calls(&self) -> &CallsStore {
        &self.calls
    }

    /// Admission -> real live projection -> append-only history commit and durable ACK.
    /// Material-free effects owe no calls work. This boundary deliberately differs from the retired
    /// empty-call-watermark benchmark, which also waited for a second database and its observers.
    pub(crate) async fn empty_effect(&mut self) -> Result<Duration> {
        let (working, idle_threads) = self.threads.split_at_mut(1);
        let active = &mut working[0];
        let sequence = active.sequence + 1;
        let id = active.sink.thread_id().to_owned();
        let write = Arc::new(HistoryExport::new(
            Arc::new(any_agent::thread::ThreadEffectBatch {
                thread_id: id.clone(),
                sequence,
                committed_at: crate::studio::benchmark::FIXTURE_TIME,
                ..Default::default()
            }),
            ThreadSnapshot {
                commit_sequence: sequence,
                ..Default::default()
            },
            None,
        ));
        let started = std::time::Instant::now();
        self.calls.observation().record_history_effect_encoding();
        active.sink.admit_export(&id, write)?;
        let write = active
            .sink
            .channel()
            .next_unprojected()
            .context("admitted benchmark effect is owed a live projection")?;
        let prepared = active.projection.prepare_committed(
            (&active.sink.thread).into(),
            &write.effect,
            &write.state,
        )?;
        active
            .sink
            .channel()
            .accept_prepared(&write, prepared.history.clone())?;
        tokio::time::timeout(
            Duration::from_secs(30),
            active.sink.channel().await_handoff_durable(&id, sequence),
        )
        .await??;
        active.sequence = sequence;
        let elapsed = started.elapsed();
        let calls = &self.calls;
        ensure!(
            calls.admitted_ticket() == 0 && calls.processed_ticket() == 0,
            "a material-free effect created a calls obligation"
        );
        for idle in idle_threads {
            ensure!(
                idle.sink.channel().subscribe().borrow().committed_sequence == 0,
                "an idle benchmark Thread acquired another Thread's progress"
            );
        }
        ensure!(
            active
                .sink
                .channel()
                .subscribe()
                .borrow()
                .committed_sequence
                == sequence,
            "benchmark effect did not advance its reliable history watermark"
        );
        Ok(elapsed)
    }

    /// Read back the authoritative reliable facts outside the per-effect latency samples.
    pub(crate) async fn verify_reliable(&self) -> Result<u64> {
        let active = &self.threads[0];
        let history = self.store.history(active.sink.thread_id()).await?;
        let status = active.sink.channel().subscribe().borrow().clone();
        ensure!(
            history.reader().head().await? == u64::from(active.sequence != 0)
                && status.committed_sequence == active.sequence,
            "reliable history verification failed"
        );
        Ok(active.sequence)
    }

    pub(crate) async fn close(self) -> Result<()> {
        let mut failures = Vec::new();
        for active in &self.threads {
            if let Err(error) = active.sink.channel().stop_and_join().await {
                failures.push(error.to_string());
            }
        }
        if let Err(error) =
            crate::studio::benchmark::wait_calls(&self.calls, self.calls.admitted_ticket()).await
        {
            failures.push(error.to_string());
        }
        if let Err(error) = self.calls.close().await {
            failures.push(error.to_string());
        }
        if let Err(error) = self.store.product().close().await {
            failures.push(error.to_string());
        }
        self.bus.close();
        ensure!(
            failures.is_empty(),
            "benchmark writer close: {}",
            failures.join("; ")
        );
        Ok(())
    }
}
