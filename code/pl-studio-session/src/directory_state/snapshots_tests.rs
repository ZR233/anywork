use crate::directory_state::thread_directory::tests::{fixture, project};
use anyhow::Result;

#[tokio::test]
async fn project_observation_wakes_only_when_the_directory_changes() -> Result<()> {
    let (_temp, events) = fixture(vec![], vec![]).await?;
    let mut updates = events.subscribe_project_directory();
    let mut entry =
        pl_studio_protocol::WorkspaceRecord::from(&project("project", "Workspace", "/workspace"));
    entry.updated_at = 1;
    assert!(events.apply_project_snapshot_delta(std::slice::from_ref(&entry), &[]));
    updates.changed().await?;
    let state = events.read_project_directory().await?;
    assert_eq!(state.state.value().unwrap().projects[0].updated_at, 1);
    assert!(!events.apply_project_snapshot_delta(std::slice::from_ref(&entry), &[]));
    assert!(!updates.has_changed()?);

    entry.updated_at = 2;
    assert!(events.apply_project_snapshot_delta(&[entry], &[]));
    updates.changed().await?;
    let changed = events.read_project_directory().await?;
    assert_eq!(changed.state.revision(), state.state.revision() + 1);
    assert_eq!(changed.state.value().unwrap().projects[0].updated_at, 2);
    events.writer.shutdown().await?;
    Ok(())
}
