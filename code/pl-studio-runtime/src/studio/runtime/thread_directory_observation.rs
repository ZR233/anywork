//! Paged directory baseline followed by frozen, ordered owner deltas.

use std::sync::{Arc, Mutex};

use pl_bus::{Broadcast, RecvError, Subscription};
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use tokio_util::sync::CancellationToken;

use super::StudioRuntime;
use super::typed_observation::{ObservationStamp, busy};
use crate::studio::StudioDirectoryState;
use crate::{
    StudioResult, StudioThreadDirectoryDelta, StudioThreadDirectoryPage, studio_error_from_anyhow,
};

const BASELINE_PAGE_LIMIT: usize = 50;

/// A bounded directory stream. On `Lagged`, reconcile with a fresh baseline
/// before applying further patches.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadDirectoryFrame {
    Snapshot {
        stamp: ObservationStamp,
        page: StudioThreadDirectoryPage,
    },
    Patch {
        stamp: ObservationStamp,
        delta: Arc<StudioThreadDirectoryDelta>,
    },
    Lagged {
        missed: u64,
    },
}

enum Buffered {
    Patch(Arc<StudioThreadDirectoryDelta>),
    Lagged(u64),
}

type Slot = Arc<Mutex<Option<Buffered>>>;

struct DirectorySignal {
    source: Subscription<StudioThreadDirectoryDelta, Broadcast>,
    slot: Slot,
}

impl PullSignal for DirectorySignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        let item = match self.source.recv().await {
            Ok(delta) => Buffered::Patch(delta),
            Err(RecvError::Lagged { missed }) => Buffered::Lagged(missed),
            Err(RecvError::Closed) => return Err(SignalClosed),
        };
        *self.slot.lock().expect("directory delivery slot") = Some(item);
        Ok(())
    }

    // Broadcast receipt consumes exactly one item. In particular the first read
    // (the baseline) must not advance the subscription's position.
    fn mark_current(&mut self) {}
}

struct DirectoryCut {
    slot: Slot,
    snapshot_delivered: bool,
}

pub struct ThreadDirectoryObservation {
    owner: StudioDirectoryState,
    owner_epoch: String,
    gate: ObservationGate<DirectorySignal, DirectoryCut>,
}

impl StudioRuntime {
    /// Registers for frozen patches before reading the first 50 rows.
    /// Opening does not read the baseline. Already queued patches are still
    /// delivered, even if their revisions are covered by the baseline.
    pub fn open_thread_directory_observation(
        &self,
        cancellation: CancellationToken,
    ) -> ThreadDirectoryObservation {
        let owner = self.agent_facility.directory_state.clone();
        let source = owner.subscribe_thread_directory_patches();
        let slot = Slot::default();
        ThreadDirectoryObservation {
            owner,
            owner_epoch: self.owner_epoch.clone(),
            gate: ObservationGate::open(
                DirectorySignal {
                    source,
                    slot: slot.clone(),
                },
                DirectoryCut {
                    slot,
                    snapshot_delivered: false,
                },
                cancellation.child_token(),
            )
            .with_runtime_cancellation(self.observations.readers_cancellation()),
        }
    }
}

impl ThreadDirectoryObservation {
    pub async fn next(&self) -> StudioResult<Option<ThreadDirectoryFrame>> {
        self.gate
            .next_async(
                busy(),
                |cut| {
                    let read_baseline = !cut.snapshot_delivered;
                    async move {
                        if !read_baseline {
                            return Ok(None);
                        }
                        self.owner
                            .read_thread_directory_page(None, BASELINE_PAGE_LIMIT)
                            .await
                            .map(Some)
                            .map_err(studio_error_from_anyhow)
                    }
                },
                |cut, page| {
                    let stamp = |revision| ObservationStamp {
                        owner_epoch: self.owner_epoch.clone(),
                        revision,
                    };
                    let frame = if let Some(page) = page {
                        let revision = page.state.revision();
                        cut.snapshot_delivered = true;
                        ThreadDirectoryFrame::Snapshot {
                            stamp: stamp(revision),
                            page,
                        }
                    } else {
                        match cut.slot.lock().expect("directory delivery slot").take() {
                            Some(Buffered::Patch(delta)) => ThreadDirectoryFrame::Patch {
                                stamp: stamp(delta.revision),
                                delta,
                            },
                            Some(Buffered::Lagged(missed)) => {
                                ThreadDirectoryFrame::Lagged { missed }
                            }
                            None => return PullStep::WaitAgain,
                        }
                    };
                    PullStep::Deliver(frame)
                },
            )
            .await
    }

    pub fn request_close(&self) {
        self.gate.request_close();
    }

    pub async fn close(&self) -> StudioResult<()> {
        self.gate
            .release(|cut| {
                cut.slot.lock().expect("directory delivery slot").take();
            })
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use anyhow::{Context as _, Result};
    use tokio::time::timeout;

    use super::*;
    use crate::studio::runtime::thread_service::test_support::{configure, options};
    use crate::studio::store::directory::{DirectoryDelta, SessionDirectoryUpsert};

    async fn next(read: &ThreadDirectoryObservation) -> Result<ThreadDirectoryFrame> {
        timeout(Duration::from_secs(5), read.next())
            .await??
            .context("directory frame")
    }

    #[tokio::test]
    async fn paged_baseline_frozen_patches_and_explicit_lag() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _provider = configure(&home).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let projects = runtime.open_project_directory_observation(CancellationToken::new());
        let baseline = projects.next().await?.context("project baseline")?;
        let project = runtime.open_project(&workspace).await?;
        let changed = timeout(Duration::from_secs(5), projects.next())
            .await??
            .context("project change")?;
        assert!(changed.stamp.revision > baseline.stamp.revision);
        assert_eq!(
            changed.value.state.value().context("projects")?.projects[0].id,
            project.id
        );
        projects.close().await?;

        // Commit cold members through the directory owner. Starting 51 live
        // agents would introduce unrelated activity patches into this stream.
        let register = |id: String, title: &str| {
            DirectoryDelta::register_session(SessionDirectoryUpsert {
                session_id: id,
                workspace_id: &project.id,
                title,
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: workspace.to_string_lossy().into_owned(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            })
            .0
        };
        let mut seed = DirectoryDelta::default();
        for n in 0..50 {
            let member = register(format!("seed-{n}"), "seed");
            seed.session_upserts.extend(member.session_upserts);
            seed.agent_upserts.extend(member.agent_upserts);
        }
        let owner = &runtime.agent_facility.directory_state;
        owner.commit_directory(seed).await?;
        let read = runtime.open_thread_directory_observation(CancellationToken::new());
        let root = "observed-root";
        owner
            .commit_directory(register(root.into(), "new root"))
            .await?;
        let ThreadDirectoryFrame::Snapshot { stamp, page } = next(&read).await? else {
            anyhow::bail!("expected paginated baseline");
        };
        let page = page.state.value().context("page")?;
        assert_eq!(page.rows.len(), 50);
        assert!(page.next_cursor.is_some());
        let ThreadDirectoryFrame::Patch {
            stamp: queued,
            delta,
        } = next(&read).await?
        else {
            anyhow::bail!("expected the patch queued before the baseline read");
        };
        assert_eq!(queued, stamp);
        assert_eq!(delta.upserted[0].thread_id, root);
        for name in ["first title", "second title"] {
            runtime
                .rename_thread(name.replace(' ', "-"), root.to_owned(), name.to_owned())
                .await?;
        }
        let mut revision = stamp.revision;
        for name in ["first title", "second title"] {
            let ThreadDirectoryFrame::Patch {
                stamp: patch,
                delta,
            } = next(&read).await?
            else {
                anyhow::bail!("expected a frozen patch");
            };
            assert_eq!(patch.owner_epoch, stamp.owner_epoch);
            assert_eq!(patch.revision, delta.revision);
            assert!(patch.revision > revision);
            assert_eq!(delta.upserted[0].thread_id, root);
            assert_eq!(delta.upserted[0].title, name);
            revision = patch.revision;
        }

        for n in 0..257 {
            runtime
                .rename_thread(format!("op-{n}"), root.to_owned(), format!("rename-{n}"))
                .await?;
        }
        assert!(matches!(
            next(&read).await?,
            ThreadDirectoryFrame::Lagged { missed: 1 }
        ));
        let ThreadDirectoryFrame::Patch { delta, .. } = next(&read).await? else {
            anyhow::bail!("expected the first retained patch after lag");
        };
        assert_eq!(delta.upserted[0].title, "rename-1");
        read.close().await?;
        assert!(read.next().await?.is_none());
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn invalid_scopes_are_rejected_at_open() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let _provider = configure(temp.path()).await?;
        let runtime = StudioRuntime::initialize(options(temp.path())).await?;
        let cancel = CancellationToken::new;
        let invalid = crate::StudioErrorCode::InvalidArgument;
        let blank = || " \t ".to_owned();
        assert_eq!(
            runtime
                .open_skills_observation(blank(), cancel())
                .err()
                .context("skills scope")?
                .code,
            invalid
        );
        assert_eq!(
            runtime
                .open_session_agents_observation(blank(), cancel())
                .err()
                .context("session scope")?
                .code,
            invalid
        );
        assert_eq!(
            runtime
                .open_child_interactions_observation(blank(), cancel())
                .await
                .err()
                .context("host scope")?
                .code,
            invalid
        );
        assert_eq!(
            runtime
                .open_thread_lsp_observation(blank(), cancel())
                .await
                .err()
                .context("LSP scope")?
                .code,
            invalid
        );
        assert_eq!(
            runtime
                .open_thread_mcp_observation(blank(), cancel())
                .err()
                .context("MCP thread scope")?
                .code,
            invalid
        );
        let error = runtime
            .open_mcp_catalog_observation(crate::McpScope::Ssh { ssh_alias: blank() }, cancel())
            .err()
            .context("MCP catalog scope")?;
        assert_eq!(error.downcast::<crate::StudioError>()?.code, invalid);
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
