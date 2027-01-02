//! Incremental global desktop facts from admitted live members, never historical rows.

use super::*;
use any_agent::thread::{
    ExecutionPhase, ThreadLifecycle, ThreadSnapshot,
    interactions::InteractionState,
    permissions::PermissionState,
    task::{TaskKind, TaskStatus},
};
use pl_studio_protocol::DesktopActivity;

pl_bus::channel_family!(DESKTOP_ACTIVITY: () => (), Signal);

#[derive(Default)]
pub(super) struct DesktopActivityIndex {
    work: HashSet<String>,
    pending: HashMap<String, HashSet<Request>>,
    watermark: u64,
    revision: u64,
}

#[derive(Hash, PartialEq, Eq)]
pub(super) enum Request {
    NativeInteraction(String),
    NativePermission(String),
    Acp(String),
}

impl StudioDirectoryState {
    pub fn subscribe_desktop_activity(&self) -> Subscription<(), Signal> {
        self.directory_updates
            .subscribe(DESKTOP_ACTIVITY.at(()))
            .expect("directory owns the signal bus")
    }

    pub(super) fn read_desktop_activity(
        &self,
        query: &ThreadDirectoryQuery,
        window: &ThreadDirectoryWindow,
        owner_epoch: &str,
    ) -> Result<ThreadDirectoryFrame> {
        let query = query.clone().normalized()?;
        if window.limit != 1 || window.before.is_some() {
            return Err(StudioError::invalid_argument(
                "Desktop activity requires a single unpaginated demand",
            )
            .into());
        }
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(ThreadDirectoryFrame {
            query,
            window: window.clone(),
            stamp: ResourceStamp {
                resource_key: "desktop-activity".into(),
                owner_epoch: owner_epoch.into(),
                revision: index.desktop_activity.revision,
            },
            thread_ids: Vec::new(),
            workspace_ids: Vec::new(),
            next_cursor: None,
            desktop_activity: Some(index.desktop_activity.snapshot()),
        })
    }
}

impl ThreadDirectoryIndex {
    pub(super) fn update_native_desktop_activity(
        &mut self,
        thread_id: &str,
        snapshot: &ThreadSnapshot,
        explicitly_closed: bool,
        baseline: bool,
    ) {
        if explicitly_closed || snapshot.lifecycle != ThreadLifecycle::Open {
            self.clear_desktop_activity(thread_id);
            return;
        }
        let pending = native_requests(snapshot);
        let working = native_has_work(snapshot, &pending);
        self.update_desktop_activity(thread_id, working, pending, baseline);
    }

    pub(super) fn clear_desktop_activity(&mut self, thread_id: &str) {
        self.update_desktop_activity(thread_id, false, HashSet::new(), true);
    }

    pub(super) fn update_desktop_activity(
        &mut self,
        thread_id: &str,
        working: bool,
        pending: HashSet<Request>,
        baseline: bool,
    ) {
        if self
            .desktop_activity
            .update(thread_id, working, pending, baseline)
        {
            let _ = self.updates.notify(DESKTOP_ACTIVITY.at(()));
        }
    }
}

impl DesktopActivityIndex {
    fn update(
        &mut self,
        thread_id: &str,
        working: bool,
        pending: HashSet<Request>,
        baseline: bool,
    ) -> bool {
        let previous = self.snapshot();
        if working {
            if !self.work.contains(thread_id) {
                self.work.insert(thread_id.to_owned());
            }
        } else {
            self.work.remove(thread_id);
        }
        let previous_pending = self.pending.get(thread_id);
        if !baseline {
            let added = pending
                .iter()
                .filter(|request| previous_pending.is_none_or(|old| !old.contains(request)))
                .count();
            self.watermark = self
                .watermark
                .checked_add(added as u64)
                .expect("desktop interaction watermark exhausted");
        }
        if pending.is_empty() {
            self.pending.remove(thread_id);
        } else if previous_pending != Some(&pending) {
            self.pending.insert(thread_id.to_owned(), pending);
        }
        if self.snapshot() == previous {
            return false;
        }
        self.revision = self
            .revision
            .checked_add(1)
            .expect("desktop activity revision exhausted");
        true
    }

    fn snapshot(&self) -> DesktopActivity {
        DesktopActivity {
            has_work: !self.work.is_empty(),
            interaction_watermark: self.watermark,
        }
    }
}

fn native_requests(snapshot: &ThreadSnapshot) -> HashSet<Request> {
    snapshot
        .interactions
        .values()
        .filter(|interaction| interaction.state == InteractionState::Pending)
        .map(|interaction| Request::NativeInteraction(interaction.request.id.clone()))
        .chain(
            snapshot
                .permissions
                .values()
                .filter(|permission| permission.state == PermissionState::Pending)
                .map(|permission| Request::NativePermission(permission.id.clone())),
        )
        .collect()
}

fn native_has_work(snapshot: &ThreadSnapshot, pending: &HashSet<Request>) -> bool {
    let execution = snapshot.execution.as_ref().is_some_and(|execution| {
        // Stopping and storage can make forward progress while the human gate
        // is still visible. Do not count the gate itself as execution.
        matches!(
            execution.phase,
            ExecutionPhase::Stopping | ExecutionPhase::AwaitingStorage
        ) || pending.is_empty()
    });
    let waiting_for_interaction = pending
        .iter()
        .any(|request| matches!(request, Request::NativeInteraction(_)));
    execution
        || snapshot.tasks.values().any(|task| {
            !task.status.is_terminal()
                // Detached processes outlive their Turns and cannot be
                // suspended in an in-process question/permission RPC.
                && (task.kind == TaskKind::Process
                    || task.status == TaskStatus::Cancelling
                    || (!waiting_for_interaction
                        && !snapshot.permissions.values().any(|permission| {
                            permission.state == PermissionState::Pending
                                && permission.task_id == task.id
                        })))
        })
}
