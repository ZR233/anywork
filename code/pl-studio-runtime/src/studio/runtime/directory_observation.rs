//! Pull-only, complete observations of a fixed directory demand.

use std::sync::Arc;

use crate::{
    StudioError, StudioErrorCode, ThreadDirectoryFrame, ThreadDirectoryQuery,
    ThreadDirectoryWindow, ThreadMetadataFrame,
};
use anyhow::Result;
use pl_studio_protocol::{DesktopActivity, ThreadDirectoryFilter};
use tokio_util::sync::CancellationToken;

use super::StudioRuntime;
use crate::studio::directory_state::StudioDirectoryState;
use pl_bus::{Signal, Subscription};
use pl_observation::{ObservationGate, PullStep};
use pl_studio_storage::studio_store::directory::{ThreadDirectoryCursor, WorkspaceDirectoryCursor};

#[derive(Clone)]
pub struct ThreadsObservation {
    inner: Arc<ThreadsInner>,
}

struct ThreadsInner {
    events: StudioDirectoryState,
    epoch: String,
    query: ThreadDirectoryQuery,
    window: ThreadDirectoryWindow,
    next: ObservationGate<Subscription<(), Signal>, Option<DirectorySelection>>,
}

type DirectorySelection = (
    Vec<String>,
    Vec<String>,
    Option<String>,
    Option<DesktopActivity>,
);

#[derive(Clone)]
pub struct ThreadMetadataObservation {
    inner: Arc<MetadataInner>,
}

struct MetadataInner {
    events: StudioDirectoryState,
    epoch: String,
    thread_id: String,
    // Outer Option is delivery memory: None means unseen, Some(None) is a delivered absence.
    next: ObservationGate<Subscription<(), Signal>, Option<Option<crate::SessionDirectoryRow>>>,
}

impl StudioRuntime {
    pub fn observe_threads(
        &self,
        query: ThreadDirectoryQuery,
        window: ThreadDirectoryWindow,
    ) -> Result<ThreadsObservation> {
        ThreadsObservation::open(
            self.workspaces.directory_state.clone(),
            self.owner_epoch().to_owned(),
            query,
            window,
            self.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_thread(&self, thread_id: String) -> Result<ThreadMetadataObservation> {
        ThreadMetadataObservation::open(
            self.workspaces.directory_state.clone(),
            self.owner_epoch().to_owned(),
            thread_id,
            self.lifecycle.observations.readers_cancellation(),
        )
    }
}

impl ThreadsObservation {
    fn open(
        events: StudioDirectoryState,
        epoch: String,
        query: ThreadDirectoryQuery,
        window: ThreadDirectoryWindow,
        runtime_cancellation: CancellationToken,
    ) -> Result<Self> {
        let query = query.normalized()?;
        window.validate()?;
        let activity_only = query.filter == ThreadDirectoryFilter::DesktopActivity;
        if activity_only && (window.limit != 1 || window.before.is_some()) {
            return Err(StudioError::invalid_argument(
                "Desktop activity requires a single unpaginated demand",
            )
            .into());
        }
        if window.before.as_ref().is_some_and(|before| {
            if query.group_by_workspace {
                WorkspaceDirectoryCursor::decode(before).is_none()
            } else {
                ThreadDirectoryCursor::decode(before).is_none()
            }
        }) {
            return Err(StudioError::invalid_argument("Invalid directory boundary").into());
        }
        // Registration precedes every initial read, including an empty result.
        let next = ObservationGate::open(
            if activity_only {
                events.subscribe_desktop_activity()
            } else {
                events.subscribe_thread_window()
            },
            None,
            CancellationToken::new(),
        )
        .with_runtime_cancellation(runtime_cancellation);
        Ok(ThreadsObservation {
            inner: Arc::new(ThreadsInner {
                events,
                epoch,
                query,
                window,
                next,
            }),
        })
    }
}

impl ThreadMetadataObservation {
    fn open(
        events: StudioDirectoryState,
        epoch: String,
        thread_id: String,
        runtime_cancellation: CancellationToken,
    ) -> Result<Self> {
        if thread_id.trim().is_empty() {
            return Err(StudioError::invalid_argument("Thread identity is required").into());
        }
        let next = ObservationGate::open(
            events.subscribe_thread_metadata(&thread_id),
            None,
            CancellationToken::new(),
        )
        .with_runtime_cancellation(runtime_cancellation);
        Ok(ThreadMetadataObservation {
            inner: Arc::new(MetadataInner {
                events,
                epoch,
                thread_id,
                next,
            }),
        })
    }
}

fn busy() -> StudioError {
    StudioError::new(
        StudioErrorCode::Busy,
        "A directory observation next read is already in flight",
        true,
    )
}

impl ThreadsObservation {
    pub async fn next(&self) -> Result<Option<ThreadDirectoryFrame>> {
        self.inner
            .next
            .next(busy().into(), |last| {
                let frame = self.inner.events.read_threads_window(
                    &self.inner.query,
                    &self.inner.window,
                    &self.inner.epoch,
                )?;
                tracing::trace!(target: "studio_directory_profile",
                    revision = frame.stamp.revision,
                    grouped = frame.query.group_by_workspace,
                    "directory window read");
                if last
                    .as_ref()
                    .is_some_and(|(threads, workspaces, cursor, activity)| {
                        threads == &frame.thread_ids
                            && workspaces == &frame.workspace_ids
                            && cursor == &frame.next_cursor
                            && activity == &frame.desktop_activity
                    })
                {
                    return Ok(PullStep::WaitAgain);
                }
                // No await separates the consistent owner read and delivery.
                *last = Some((
                    frame.thread_ids.clone(),
                    frame.workspace_ids.clone(),
                    frame.next_cursor.clone(),
                    frame.desktop_activity,
                ));
                tracing::trace!(target: "studio_directory_profile",
                    revision = frame.stamp.revision,
                    "directory window delivered");
                Ok(PullStep::Deliver(frame))
            })
            .await
    }

    pub fn request_close(&self) {
        self.inner.next.request_close();
    }

    pub async fn close(&self) -> Result<()> {
        self.inner
            .next
            .release(|last| {
                last.take();
            })
            .await;
        Ok(())
    }
}

impl ThreadMetadataObservation {
    pub async fn next(&self) -> Result<Option<ThreadMetadataFrame>> {
        self.inner
            .next
            .next(busy().into(), |last| {
                let frame = self
                    .inner
                    .events
                    .read_thread_metadata(&self.inner.thread_id, &self.inner.epoch)?;
                tracing::trace!(target: "studio_directory_profile",
                    revision = frame.stamp.revision,
                    "directory metadata read");
                if last.as_ref() == Some(&frame.row) {
                    return Ok(PullStep::WaitAgain);
                }
                *last = Some(frame.row.clone());
                tracing::trace!(target: "studio_directory_profile",
                    revision = frame.stamp.revision,
                    "directory metadata delivered");
                Ok(PullStep::Deliver(frame))
            })
            .await
    }

    pub fn request_close(&self) {
        self.inner.next.request_close();
    }

    pub async fn close(&self) -> Result<()> {
        self.inner
            .next
            .release(|last| {
                last.take();
            })
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::StudioStore;
    use anyhow::Context;
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

    async fn fixture() -> Result<(tempfile::TempDir, StudioDirectoryState)> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.product().clone());
        let events = StudioDirectoryState::new(store, writer, pl_bus::Bus::new());
        events.initialize_directories().await?;
        Ok((temp, events))
    }

    fn row(id: &str, time: i64) -> crate::SessionDirectoryRow {
        crate::SessionDirectoryRow {
            session_id: id.into(),
            agent_id: id.into(),
            parent_agent_id: None,
            thread_id: id.into(),
            workspace_id: "directory-pull-fixture".into(),
            title: id.into(),
            mode: Some(crate::mode::ThreadModeId::auto()),
            workspace_mode: crate::ThreadWorkspaceMode::Local,
            delegation_mode: Default::default(),
            delegation_preference: Default::default(),
            workspace_path: format!("/tmp/{id}"),
            role: crate::config::ROOT_AGENT_ROUTE_KEY.into(),
            backend: crate::AgentBackend::Native {
                config: crate::NativeAgentConfig {
                    route: None,
                    system_instructions: None,
                },
                status: crate::ThreadStatus::Idle,
            },
            acp_activity: None,
            created_at: time,
            updated_at: time,
            last_user_message_at: None,
            archived: false,
        }
    }

    fn observe(events: &StudioDirectoryState, limit: u32) -> Result<ThreadsObservation> {
        ThreadsObservation::open(
            events.clone(),
            "pull-fixture".into(),
            ThreadDirectoryQuery::default(),
            ThreadDirectoryWindow {
                before: None,
                limit,
            },
            CancellationToken::new(),
        )
    }

    fn observe_metadata(
        events: &StudioDirectoryState,
        thread_id: &str,
    ) -> Result<ThreadMetadataObservation> {
        ThreadMetadataObservation::open(
            events.clone(),
            "pull-fixture".into(),
            thread_id.into(),
            CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn acp_activity_wakes_only_its_row_and_rejects_the_retired_instance() -> Result<()> {
        use crate::AcpDirectoryActivity::{Cancelling, Parked, Running, WaitingInteraction};

        let (_temp, events) = fixture().await?;
        let mut cold = row("a", 3);
        cold.mode = None;
        cold.backend = crate::AgentBackend::Acp {
            reference: crate::AcpSessionReference {
                account_id: "peer".into(),
                acp_session_id: "external".into(),
                cwd: "/tmp/a".into(),
            },
        };
        events
            .apply_thread_delta(vec![cold.clone(), row("b", 2)], vec![])
            .await?;
        let structure = observe(&events, 1)?;
        let selected = structure.next().await?.unwrap();
        let a = observe_metadata(&events, "a")?;
        let b = observe_metadata(&events, "b")?;
        assert_eq!(a.next().await?.unwrap().row, Some(cold.clone()));
        b.next().await?;
        let mut next_structure = Box::pin(structure.next());
        assert!(futures::poll!(next_structure.as_mut()).is_pending());

        let (_, member) = events
            .directory_facts("a")
            .context("published ACP member")?;
        let old = events
            .attach_acp_activity(&member, 1)
            .context("first instance")?;
        old.update(Some(Running));
        let frame = a.next().await?.unwrap();
        let mut expected = cold.clone();
        expected.acp_activity = Some(Running);
        assert_eq!(frame.row, Some(expected.clone()));
        let current = events
            .attach_acp_activity_with(&member, 2, Some(Parked))
            .context("new instance")?;
        expected.acp_activity = Some(Parked);
        assert_eq!(a.next().await?.unwrap().row, Some(expected.clone()));
        old.update(Some(Cancelling));
        current.update(Some(WaitingInteraction));
        let new_frame = a.next().await?.unwrap();
        assert!(new_frame.stamp.revision > frame.stamp.revision);
        expected.acp_activity = Some(WaitingInteraction);
        assert_eq!(new_frame.row, Some(expected));
        drop(old);
        drop(current);
        assert_eq!(a.next().await?.unwrap().row, Some(cold));
        assert!(events.attach_acp_activity(&member, 1).is_none());
        assert!(futures::poll!(next_structure.as_mut()).is_pending());
        let fresh = observe(&events, 1)?;
        let fresh = fresh.next().await?.unwrap();
        assert_eq!(fresh.thread_ids, selected.thread_ids);
        assert_eq!(fresh.next_cursor, selected.next_cursor);
        Ok(())
    }

    #[tokio::test]
    async fn mark_before_read_keeps_changes_pending_and_next_cancellation_keeps_demand()
    -> Result<()> {
        let (_temp, events) = fixture().await?;
        let observation = observe(&events, 2)?;
        assert!(events.has_thread_window_subscribers());
        // 首个 next 消费初始基线读取；此后的 next 必须等待新唤醒。
        let baseline = observation.next().await?.expect("initial baseline");
        assert!(baseline.thread_ids.is_empty());
        events
            .apply_thread_delta(vec![row("during-read", 1)], vec![])
            .await?;
        let delivered = observation
            .next()
            .await?
            .expect("change committed before the cancelled wait");
        assert_eq!(delivered.thread_ids, ["during-read"]);
        let mut waiting = Box::pin(observation.next());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        drop(waiting);
        assert!(events.has_thread_window_subscribers());
        events
            .apply_thread_delta(vec![row("after-cancel", 2)], vec![])
            .await?;
        let frame = observation
            .next()
            .await?
            .expect("retained demand after cancelled next");
        assert_eq!(frame.thread_ids, ["after-cancel", "during-read"]);
        observation.close().await?;
        assert!(!events.has_thread_window_subscribers());
        // 关闭释放登记：关闭期间提交的唤醒不会被后来的登记重放，观察方必须重新读基线。
        events
            .apply_thread_delta(vec![row("after-close", 3)], vec![])
            .await?;
        let mut fresh = events.subscribe_thread_window();
        assert!(
            futures::poll!(Box::pin(fresh.changed())).is_pending(),
            "关闭期间提交的唤醒不得被后来的登记重放（有界窗口观察）"
        );
        Ok(())
    }

    #[tokio::test]
    async fn registration_and_consumer_in_flight_changes_are_retained() -> Result<()> {
        let (_temp, events) = fixture().await?;
        let observation = observe(&events, 2)?;
        // This mutation falls after registration but before the initial next.
        events
            .apply_thread_delta(vec![row("old", 1), row("head", 3)], vec![])
            .await?;
        let first = observation.next().await?.expect("initial result");
        assert_eq!(first.thread_ids[0], "head");
        assert_eq!(first.stamp.resource_key, "thread-directory");
        let wire = serde_json::to_value(&first)?;
        assert_eq!(wire["threadIds"], serde_json::json!(["head", "old"]));
        assert!(wire.get("rows").is_none());

        // A completed native read has not yet been accepted by its consumer.
        let mut outside = row("outside", 2);
        outside.title = "renamed while accepting".into();
        events
            .apply_thread_delta(vec![outside.clone()], vec![])
            .await?;
        let next = observation.next().await?.expect("retained notification");
        assert!(next.stamp.revision > first.stamp.revision);
        assert_eq!(next.thread_ids, ["head", "outside"]);
        assert!(next.next_cursor.is_some());
        observation.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn selected_metadata_and_reopened_large_window_are_independent() -> Result<()> {
        let (_temp, events) = fixture().await?;
        events
            .apply_thread_delta(
                (0..90).map(|n| row(&format!("row-{n:03}"), n)).collect(),
                vec![],
            )
            .await?;
        let selected = observe_metadata(&events, "row-000")?;
        let wide = observe(&events, 80)?;
        let before = wide.next().await?.expect("wide result");
        assert_eq!(before.thread_ids.len(), 80);
        assert_eq!(before.thread_ids.last().unwrap(), "row-010");
        assert_eq!(
            selected.next().await?.unwrap().row.unwrap().thread_id,
            "row-000"
        );
        wide.close().await?;

        let mut outside = row("row-000", 0);
        outside.title = "changed outside list".into();
        outside.archived = true;
        events.apply_thread_delta(vec![outside], vec![]).await?;
        let entity = selected.next().await?.expect("independent entity update");
        assert!(entity.row.as_ref().unwrap().archived);
        assert_eq!(entity.row.as_ref().unwrap().title, "changed outside list");
        let reopened = observe(&events, 80)?;
        let after = reopened.next().await?.expect("same complete demand");
        assert_eq!(after.window, before.window);
        assert_eq!(after.thread_ids.len(), 80);
        assert_eq!(after.thread_ids.last().unwrap(), "row-010");
        assert!(after.stamp.revision > before.stamp.revision);
        reopened.close().await?;
        selected.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn close_wakes_the_actual_next_and_releases_its_receiver() -> Result<()> {
        let (_temp, events) = fixture().await?;
        let observation = observe(&events, 20)?;
        assert!(observation.next().await?.unwrap().thread_ids.is_empty());
        let mut waiting = std::pin::pin!(observation.next());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        let error = observation
            .next()
            .await
            .expect_err("concurrent next is rejected");
        assert_eq!(
            error.downcast_ref::<StudioError>().unwrap().code,
            StudioErrorCode::Busy
        );
        observation.request_close();
        assert!(waiting.await?.is_none());
        observation.close().await?;
        assert!(!events.has_thread_window_subscribers());
        assert!(observation.next().await?.is_none());

        let missing = observe_metadata(&events, "missing")?;
        assert!(missing.next().await?.unwrap().row.is_none());
        events
            .apply_thread_delta(vec![row("missing", 1)], vec![])
            .await?;
        assert_eq!(
            missing.next().await?.unwrap().row.unwrap().thread_id,
            "missing"
        );
        missing.close().await?;
        assert!(missing.next().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn runtime_shutdown_retires_window_and_metadata_reads() -> Result<()> {
        let (_temp, events) = fixture().await?;
        let shutdown = CancellationToken::new();
        let window = ThreadsObservation::open(
            events.clone(),
            "epoch".into(),
            ThreadDirectoryQuery::default(),
            ThreadDirectoryWindow {
                before: None,
                limit: 1,
            },
            shutdown.clone(),
        )?;
        let metadata = ThreadMetadataObservation::open(
            events.clone(),
            "epoch".into(),
            "a".into(),
            shutdown.clone(),
        )?;
        assert!(window.next().await?.unwrap().thread_ids.is_empty());
        assert!(metadata.next().await?.unwrap().row.is_none());
        let mut window_read = std::pin::pin!(window.next());
        let mut metadata_read = std::pin::pin!(metadata.next());
        assert!(futures::poll!(window_read.as_mut()).is_pending());
        assert!(futures::poll!(metadata_read.as_mut()).is_pending());

        shutdown.cancel();
        assert!(matches!(
            futures::poll!(window_read.as_mut()),
            std::task::Poll::Ready(Ok(None))
        ));
        assert!(matches!(
            futures::poll!(metadata_read.as_mut()),
            std::task::Poll::Ready(Ok(None))
        ));

        events.apply_thread_delta(vec![row("a", 1)], vec![]).await?;
        assert!(window.next().await?.is_none());
        assert!(metadata.next().await?.is_none());
        window.close().await?;
        metadata.close().await?;
        assert!(!events.has_thread_window_subscribers());
        Ok(())
    }

    #[tokio::test]
    async fn content_only_changes_do_not_deliver_structure_or_wake_unrelated_metadata() -> Result<()>
    {
        let (_temp, events) = fixture().await?;
        events
            .apply_thread_delta(vec![row("a", 2), row("b", 1)], vec![])
            .await?;
        let list = observe(&events, 1)?;
        let a = observe_metadata(&events, "a")?;
        let b = observe_metadata(&events, "b")?;
        let first = list.next().await?.unwrap();
        assert_eq!(first.thread_ids, ["a"]);
        a.next().await?.unwrap();
        let baseline_b = b.next().await?.unwrap();

        let mut changed = row("a", 2);
        changed.title = "new title".into();
        events.apply_thread_delta(vec![changed], vec![]).await?;
        assert_eq!(a.next().await?.unwrap().row.unwrap().title, "new title");
        assert_eq!(
            events.read_thread_metadata("b", "epoch")?.row,
            baseline_b.row
        );
        let mut next_structure = std::pin::pin!(list.next());
        assert!(futures::poll!(next_structure.as_mut()).is_pending());
        events.patch_thread_runtime(
            events.begin_native_observation("a").as_ref(),
            crate::ThreadStatus::Running,
            2,
            &any_agent::thread::ThreadSnapshot::default(),
            None,
        )?;
        assert_eq!(
            a.next().await?.unwrap().row.unwrap().native_status(),
            Some(crate::ThreadStatus::Running)
        );
        assert!(futures::poll!(next_structure.as_mut()).is_pending());

        // The existing next must still notice a member moving in from outside its fixed window.
        let mut moved = row("b", 1);
        moved.last_user_message_at = Some(3);
        events.apply_thread_delta(vec![moved], vec![]).await?;
        let next = next_structure.await?.unwrap();
        assert_eq!(next.thread_ids, ["b"]);
        assert!(next.stamp.revision > first.stamp.revision);
        list.close().await?;
        a.close().await?;
        b.close().await?;
        assert!(!events.has_metadata_subscribers("a"));
        assert!(!events.has_metadata_subscribers("b"));
        Ok(())
    }

    #[tokio::test]
    async fn metadata_registration_is_shared_reclaimed_and_survives_cancelled_next() -> Result<()> {
        let (_temp, events) = fixture().await?;
        let a = observe_metadata(&events, "a")?;
        let other = observe_metadata(&events, "a")?;
        assert!(events.has_metadata_subscribers("a"));
        assert!(a.next().await?.unwrap().row.is_none());
        let mut waiting = Box::pin(a.next());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        let error = a.next().await.expect_err("one in-flight metadata read");
        assert_eq!(
            error.downcast_ref::<StudioError>().unwrap().code,
            StudioErrorCode::Busy
        );
        drop(waiting); // Cancel just next, not its owning observation.
        events.apply_thread_delta(vec![row("a", 1)], vec![]).await?;
        assert_eq!(a.next().await?.unwrap().row.unwrap().thread_id, "a");
        a.close().await?;
        assert!(events.has_metadata_subscribers("a"));
        assert!(other.next().await?.unwrap().row.is_some());
        let mut waiting = std::pin::pin!(other.next());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        other.request_close();
        assert!(waiting.await?.is_none());
        other.close().await?;
        assert!(!events.has_metadata_subscribers("a"));
        let dropped = observe_metadata(&events, "missing")?;
        assert!(events.has_metadata_subscribers("missing"));
        drop(dropped);
        assert!(
            !events.has_metadata_subscribers("missing"),
            "abandoned handles release registration"
        );
        Ok(())
    }

    #[tokio::test]
    async fn session_facts_notify_actual_members_with_distinct_identities() -> Result<()> {
        use pl_studio_storage::studio_store::directory::DirectoryDelta;

        let (_temp, events) = fixture().await?;
        let mut root = row("root-thread", 1);
        // Native persistence retains the physical root Thread as its Session ID.
        // Agent IDs and member Thread IDs are independent.
        root.session_id = root.thread_id.clone();
        root.agent_id = "root-agent".into();
        let mut child = row("child-thread", 1);
        child.session_id = root.session_id.clone();
        child.agent_id = "child-agent".into();
        child.parent_agent_id = Some(root.agent_id.clone());
        events
            .apply_thread_delta(vec![root.clone(), child], vec![])
            .await?;
        let root_observation = observe_metadata(&events, &root.thread_id)?;
        let child_observation = observe_metadata(&events, "child-thread")?;
        let unrelated = observe_metadata(&events, "unrelated")?;
        root_observation.next().await?;
        child_observation.next().await?;
        unrelated.next().await?;

        // Native mode belongs only to the root; it cannot wake or fabricate mode for a child.
        events
            .commit_observed_thread_mode(
                &root.thread_id,
                crate::mode::ThreadModeId::new("mode.custom").unwrap(),
                2,
            )
            .await?;
        assert_eq!(
            root_observation.next().await?.unwrap().row.unwrap().mode,
            Some(crate::mode::ThreadModeId::new("mode.custom").unwrap())
        );
        assert_eq!(
            events
                .read_thread_metadata("child-thread", "epoch")?
                .row
                .unwrap()
                .mode,
            None
        );
        // A recent-user-message watermark is projected on the root only.
        events.record_user_message("child-thread", 3);
        assert_eq!(
            root_observation
                .next()
                .await?
                .unwrap()
                .row
                .unwrap()
                .last_user_message_at,
            Some(3)
        );

        events
            .commit_directory(DirectoryDelta::archive_sessions(vec![
                root.session_id.clone(),
            ]))
            .await?;
        for observation in [&root_observation, &child_observation] {
            assert!(observation.next().await?.unwrap().row.unwrap().archived);
        }
        let (baseline, _) = events.directory_facts(&root.thread_id).unwrap();
        let mut restored = baseline.clone();
        restored.archived = false;
        events.commit_session_update(baseline, restored).await?;
        for observation in [&root_observation, &child_observation] {
            assert!(!observation.next().await?.unwrap().row.unwrap().archived);
        }
        // Root deletion removes its complete member set.
        events
            .commit_directory(DirectoryDelta::delete_threads(vec![root.thread_id]))
            .await?;
        for observation in [&root_observation, &child_observation] {
            assert!(observation.next().await?.unwrap().row.is_none());
            observation.close().await?;
        }
        unrelated.close().await?;
        for id in ["root-thread", "child-thread", "unrelated"] {
            assert!(!events.has_metadata_subscribers(id));
        }
        Ok(())
    }

    #[tokio::test]
    async fn cursor_and_project_search_changes_are_structure_dependencies() -> Result<()> {
        use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectRemoval};

        let (_temp, events) = fixture().await?;
        events.apply_thread_delta(vec![row("a", 2)], vec![]).await?;
        let list = observe(&events, 1)?;
        let first = list.next().await?.unwrap();
        assert_eq!(first.thread_ids, ["a"]);
        assert!(first.next_cursor.is_none());
        events.apply_thread_delta(vec![row("b", 1)], vec![]).await?;
        let boundary = list.next().await?.unwrap();
        assert_eq!(boundary.thread_ids, first.thread_ids);
        assert!(
            boundary.next_cursor.is_some(),
            "boundary-only changes must be delivered"
        );

        let search = ThreadsObservation::open(
            events.clone(),
            "epoch".into(),
            ThreadDirectoryQuery {
                search: Some("needle".into()),
                ..Default::default()
            },
            ThreadDirectoryWindow {
                before: None,
                limit: 2,
            },
            CancellationToken::new(),
        )?;
        let metadata = observe_metadata(&events, "a")?;
        metadata.next().await?;
        assert!(search.next().await?.unwrap().thread_ids.is_empty());
        events
            .apply_project_entry(crate::WorkspaceRecord {
                id: "directory-pull-fixture".into(),
                kind: crate::WorkspaceKind::Project,
                name: "Needle".into(),
                path: "/workspace".into(),
                ssh_alias: None,
                updated_at: 3,
            })
            .await;
        assert_eq!(search.next().await?.unwrap().thread_ids, ["a", "b"]);
        let mut unchanged = Box::pin(list.next());
        assert!(
            futures::poll!(unchanged.as_mut()).is_pending(),
            "project rename must not resend an unchanged list"
        );
        drop(unchanged);

        events
            .commit_directory(DirectoryDelta {
                project_removals: vec![ProjectRemoval {
                    workspace_id: "directory-pull-fixture".into(),
                    session_ids: vec!["a".into(), "b".into()],
                    closed_at: 4,
                }],
                ..Default::default()
            })
            .await?;
        assert!(metadata.next().await?.unwrap().row.unwrap().archived);
        assert!(search.next().await?.unwrap().thread_ids.is_empty());
        assert!(list.next().await?.unwrap().thread_ids.is_empty());
        metadata.close().await?;
        list.close().await?;
        search.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn metadata_notifications_do_not_infer_thread_from_session_or_agent() -> Result<()> {
        let (_temp, events) = fixture().await?;
        let mut root = row("thread", 1);
        root.session_id = "session".into();
        root.agent_id = "agent".into();
        let mut child = row("child-thread", 1);
        child.session_id = root.session_id.clone();
        child.agent_id = "child-agent".into();
        child.parent_agent_id = Some(root.agent_id.clone());
        events
            .apply_thread_delta(vec![root.clone(), child], vec![])
            .await?;
        let observed = observe_metadata(&events, "child-thread")?;
        observed.next().await?;
        root.archived = true;
        events.apply_thread_delta(vec![root], vec![]).await?;
        assert!(observed.next().await?.unwrap().row.unwrap().archived);
        // Removal references Thread IDs, not Agent IDs.
        events
            .apply_thread_delta(vec![], vec!["child-thread".into()])
            .await?;
        assert!(observed.next().await?.unwrap().row.is_none());
        observed.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn desktop_activity_observes_native_background_work_and_only_new_requests() -> Result<()>
    {
        use any_agent::context::OpaquePayload;
        use any_agent::thread::{
            ActiveExecution, ExecutionPhase, ThreadSnapshot,
            permissions::{PermissionRecord, PermissionState},
            task::{LifetimeOwner, TaskKind, TaskRecord, TaskStatus},
        };

        let (_temp, events) = fixture().await?;
        let visible = row("visible", 10);
        let background = row("background", 2);
        let mut child = row("background-child", 1);
        child.session_id.clone_from(&background.session_id);
        child.parent_agent_id = Some(background.agent_id.clone());
        events
            .apply_thread_delta(vec![visible, background, child], vec![])
            .await?;
        let list = observe(&events, 1)?;
        assert_eq!(list.next().await?.unwrap().thread_ids, ["visible"]);
        let activity = observe_desktop(&events)?;
        assert_desktop_cut(&activity, false, 0).await?;

        let id = "background-child";
        let token = events
            .begin_native_observation(id)
            .context("native member")?;
        let patch = |snapshot: &ThreadSnapshot| -> Result<()> {
            events
                .patch_thread_runtime(Some(&token), crate::ThreadStatus::Idle, 0, snapshot, None)?
                .context("current native observation")?;
            Ok(())
        };
        let mut snapshot = ThreadSnapshot::default();
        let replayed = native_question("first-cut");
        snapshot
            .interactions
            .insert(replayed.request.id.clone(), replayed);
        patch(&snapshot)?;
        assert!(futures::poll!(Box::pin(activity.next())).is_pending());

        snapshot.interactions.clear();
        snapshot.observation_revision += 1;
        snapshot.execution = Some(ActiveExecution {
            id: "execution".into(),
            phase: ExecutionPhase::Running,
            turn_id: Some("turn".into()),
        });
        patch(&snapshot)?;
        assert_desktop_cut(&activity, true, 0).await?;

        let question = native_question("live-question");
        snapshot
            .interactions
            .insert(question.request.id.clone(), question);
        snapshot.observation_revision += 1;
        snapshot.execution.as_mut().unwrap().phase = ExecutionPhase::Waiting;
        patch(&snapshot)?;
        assert_desktop_cut(&activity, false, 1).await?;

        snapshot.permissions.insert(
            "permission:call".into(),
            PermissionRecord {
                created_at: 0,
                updated_at: 0,
                response: None,
                id: "permission:call".into(),
                task_id: "task".into(),
                call_id: "call".into(),
                turn_id: "turn".into(),
                tool_id: "tool".into(),
                revision: 1,
                payload: OpaquePayload::text("{}"),
                state: PermissionState::Pending,
            },
        );
        snapshot.observation_revision += 1;
        patch(&snapshot)?;
        assert_desktop_cut(&activity, false, 2).await?;
        patch(&snapshot)?;
        assert!(futures::poll!(Box::pin(activity.next())).is_pending());

        snapshot.interactions.clear();
        snapshot.permissions.clear();
        snapshot.execution.as_mut().unwrap().phase = ExecutionPhase::Running;
        snapshot.observation_revision += 1;
        patch(&snapshot)?;
        assert_desktop_cut(&activity, true, 2).await?;
        snapshot.execution = None;
        snapshot.tasks.insert(
            "background-process".into(),
            TaskRecord {
                id: "background-process".into(),
                kind: TaskKind::Process,
                lifetime_owner: LifetimeOwner::Thread,
                origin_program_id: None,
                process_domain: None,
                wake_interval: None,
                started_at_ms: None,
                finished_at_ms: None,
                parent_call_id: None,
                invocation: None,
                call_id: "call-bg".into(),
                tool_id: "process".into(),
                turn_id: "turn".into(),
                revision: 1,
                status: TaskStatus::Running,
                cancel_requested: false,
                acknowledgement: None,
                external_epoch: None,
                started_sequence: None,
            },
        );
        snapshot.observation_revision += 1;
        patch(&snapshot)?;
        assert!(
            futures::poll!(Box::pin(activity.next())).is_pending(),
            "a detached process must keep the already-held wakelock after its Turn"
        );
        snapshot.tasks.clear();
        snapshot.observation_revision += 1;
        patch(&snapshot)?;
        assert_desktop_cut(&activity, false, 2).await?;
        activity.close().await?;
        list.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn desktop_activity_acp_dedupes_baselines_and_revokes_retired_members() -> Result<()> {
        use crate::AcpDirectoryActivity::{Running, WaitingInteraction};

        let (_temp, events) = fixture().await?;
        let mut external = row("external", 1);
        external.mode = None;
        external.backend = crate::AgentBackend::Acp {
            reference: crate::AcpSessionReference {
                account_id: "peer".into(),
                acp_session_id: "remote".into(),
                cwd: "/tmp".into(),
            },
        };
        events.apply_thread_delta(vec![external], vec![]).await?;
        let activity = observe_desktop(&events)?;
        assert_desktop_cut(&activity, false, 0).await?;
        let (_, agent) = events.directory_facts("external").context("ACP agent")?;
        let first = events
            .attach_acp_activity_with_requests(
                &agent,
                1,
                Some(WaitingInteraction),
                false,
                vec!["plan:baseline".into()],
            )
            .context("observe ACP")?;
        assert!(futures::poll!(Box::pin(activity.next())).is_pending());
        let pending = vec!["plan:baseline".into(), "permission:new".into()];
        first.update_with_requests(Some(WaitingInteraction), false, pending.clone());
        assert_desktop_cut(&activity, false, 1).await?;
        assert_desktop_cut(&observe_desktop(&events)?, false, 1).await?;

        let replacement = events
            .attach_acp_activity_with_requests(&agent, 2, Some(WaitingInteraction), false, pending)
            .context("replace ACP instance")?;
        first.update_with_requests(Some(Running), true, vec!["stale".into()]);
        drop(first);
        assert!(futures::poll!(Box::pin(activity.next())).is_pending());

        replacement.update_with_requests(Some(Running), true, vec![]);
        assert_desktop_cut(&activity, true, 1).await?;
        drop(replacement);
        assert_desktop_cut(&activity, false, 1).await?;
        activity.close().await?;
        Ok(())
    }

    fn observe_desktop(events: &StudioDirectoryState) -> Result<ThreadsObservation> {
        ThreadsObservation::open(
            events.clone(),
            "desktop-fixture".into(),
            ThreadDirectoryQuery {
                filter: ThreadDirectoryFilter::DesktopActivity,
                ..Default::default()
            },
            ThreadDirectoryWindow {
                before: None,
                limit: 1,
            },
            CancellationToken::new(),
        )
    }

    async fn assert_desktop_cut(
        observation: &ThreadsObservation,
        has_work: bool,
        watermark: u64,
    ) -> Result<()> {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), observation.next())
            .await??
            .context("desktop cut")?;
        assert!(frame.thread_ids.is_empty());
        assert!(frame.workspace_ids.is_empty());
        assert_eq!(frame.stamp.resource_key, "desktop-activity");
        assert_eq!(
            frame.desktop_activity,
            Some(DesktopActivity {
                has_work,
                interaction_watermark: watermark
            }),
        );
        Ok(())
    }

    fn native_question(id: &str) -> any_agent::thread::interactions::InteractionRecord {
        use any_agent::thread::interactions::{
            InteractionRecord, InteractionRequest, InteractionState,
        };

        InteractionRecord {
            created_at: 0,
            updated_at: 0,
            continuation_id: None,
            request: InteractionRequest {
                id: id.into(),
                turn_id: "turn".into(),
                payload: any_agent::context::OpaquePayload::text("{}"),
            },
            revision: 1,
            state: InteractionState::Pending,
            extension_mutations: Vec::new(),
        }
    }
}
