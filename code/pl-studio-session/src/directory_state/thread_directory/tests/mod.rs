use super::*;
use crate::records::{AgentDirectoryRecord, SessionDirectoryRecord, row_projection};
use pl_studio_storage::studio_store::directory::ProjectDirectoryRecord;
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
use tokio::sync::oneshot;

type Checkpoint = (oneshot::Sender<()>, oneshot::Receiver<()>);

fn checkpoint() -> (oneshot::Receiver<()>, oneshot::Sender<()>, Checkpoint) {
    let (entered, reached) = oneshot::channel();
    let (release, released) = oneshot::channel();
    (reached, release, (entered, released))
}

async fn reach(checkpoint: Option<Checkpoint>) {
    if let Some((entered, release)) = checkpoint {
        entered.send(()).unwrap();
        release.await.unwrap();
    }
}

async fn commit_at_boundaries(
    events: &StudioDirectoryState,
    delta: DirectoryDelta,
    bases: DirectoryBaselines,
    before: Option<Checkpoint>,
    after: Option<Checkpoint>,
) -> Result<Option<StudioThreadDirectoryDelta>> {
    let _command = events.directory_commands.lock().await;
    reach(before).await;
    let saved = events.persist_directory_commit(delta, bases).await?;
    reach(after).await;
    events.publish_directory_commit(saved)
}

/// root 目录行：`session_id == agent_id == thread_id`，排序键取 `sort_time`。
pub(super) fn row(id: &str, workspace_id: &str, sort_time: i64) -> SessionDirectoryRow {
    SessionDirectoryRow {
        session_id: id.into(),
        agent_id: id.into(),
        parent_agent_id: None,
        thread_id: id.into(),
        workspace_id: workspace_id.into(),
        title: format!("Thread {id}"),
        mode: Some(pl_studio_protocol::ThreadModeId::auto()),
        workspace_mode: pl_studio_protocol::ThreadWorkspaceMode::Local,
        delegation_mode: Default::default(),
        delegation_preference: Default::default(),
        workspace_path: format!("/tmp/{id}"),
        role: pl_studio_config::ROOT_AGENT_ROUTE_KEY.into(),
        backend: pl_studio_protocol::AgentBackend::Native {
            config: pl_studio_protocol::NativeAgentConfig {
                route: None,
                system_instructions: None,
            },
            status: pl_studio_protocol::ThreadStatus::Idle,
        },
        acp_activity: None,
        created_at: sort_time,
        updated_at: sort_time,
        last_user_message_at: Some(sort_time),
        archived: false,
    }
}

/// 从 root/child 目录行拆出持久化的会话与成员事实（与 owner 的 `index_insert_row`
/// 拆分方向一致：会话级事实只随 root 行建立）。
pub(super) fn session_from_row(row: &SessionDirectoryRow) -> SessionDirectoryRecord {
    SessionDirectoryRecord {
        session_id: row.session_id.clone(),
        root_agent_id: row.agent_id.clone(),
        workspace_id: row.workspace_id.clone(),
        title: row.title.clone(),
        acp_title: matches!(&row.backend, pl_studio_protocol::AgentBackend::Acp { .. }).then_some(
            AcpDirectoryTitle {
                label: AcpTitleLabel::Legacy,
                peer: None,
            },
        ),
        native_mode: row.mode.clone(),
        workspace_mode: row.workspace_mode,
        delegation_mode: row.delegation_mode,
        delegation_preference: row.delegation_preference,
        workspace_path: row.workspace_path.clone(),
        created_at: row.created_at,
        updated_at: row.updated_at,
        last_user_message_at: row.last_user_message_at,
        archived: row.archived,
    }
}

pub(super) fn agent_from_row(row: &SessionDirectoryRow) -> AgentDirectoryRecord {
    AgentDirectoryRecord {
        agent_id: row.agent_id.clone(),
        session_id: row.session_id.clone(),
        parent_agent_id: row.parent_agent_id.clone(),
        thread_id: row.thread_id.clone(),
        role: row.role.clone(),
        title: (!row.is_root_row()).then(|| row.title.clone()),
        backend: row.backend.clone(),
        explicitly_closed: false,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

pub(super) fn set_status(row: &mut SessionDirectoryRow, next: pl_studio_protocol::ThreadStatus) {
    let pl_studio_protocol::AgentBackend::Native { status, .. } = &mut row.backend else {
        panic!("Native fixture required");
    };
    *status = next;
}

pub async fn fixture(
    rows: Vec<SessionDirectoryRow>,
    projects: Vec<ProjectDirectoryRecord>,
) -> Result<(tempfile::TempDir, StudioDirectoryState)> {
    let temp = tempfile::tempdir()?;
    let store =
        crate::directory_state::test_support::open_storage(&temp.path().join("data/studio.sqlite"))
            .await?;
    if !rows.is_empty() || !projects.is_empty() {
        let mut sessions = Vec::new();
        let mut agents = Vec::new();
        for row in rows {
            if row.is_root_row() {
                sessions.push(session_from_row(&row));
            }
            agents.push(agent_from_row(&row));
        }
        store
            .persist_directory_summaries(&DirectoryDelta {
                project_upserts: projects,
                session_upserts: sessions,
                agent_upserts: agents,
                ..Default::default()
            })
            .await?;
    }
    let writer = ThreadWriteBehindWriter::new(store.clone());
    let events = StudioDirectoryState::new(
        store,
        writer,
        pl_bus::Bus::new(),
        crate::directory_state::test_support::validate_lease,
    );
    events.initialize_directories().await?;
    Ok((temp, events))
}

pub fn project(id: &str, name: &str, path: &str) -> ProjectDirectoryRecord {
    ProjectDirectoryRecord {
        id: id.into(),
        kind: pl_studio_protocol::WorkspaceKind::Project,
        name: name.into(),
        path: path.into(),
        ssh_alias: None,
        created_at: 1,
        updated_at: 1,
        last_opened_at: None,
        closed: false,
    }
}

pub(super) fn workspace(project: &ProjectDirectoryRecord) -> pl_studio_protocol::WorkspaceRecord {
    pl_studio_protocol::WorkspaceRecord::from(project)
}

pub(super) fn query(
    events: &StudioDirectoryState,
    query: &ThreadDirectoryQuery,
    before: Option<String>,
    limit: u32,
) -> Result<DirectoryRead> {
    events.read_threads_window_inner(
        query,
        &ThreadDirectoryWindow { before, limit },
        "owner-test",
    )
}

mod agent_directory;

mod commit;

mod consistency;

mod contention;

mod hot;

mod window;

mod agent_publication;
mod index;
