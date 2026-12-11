use super::*;

/// Inject an inconsistent catalog at the real persistence boundary to exercise recovery.
/// Normal test setup must use `CatalogStore::apply_delta` and keep its validation.
pub async fn replace_records_unchecked(
    catalog: &CatalogStore,
    sessions: Vec<SessionDirectoryRecord>,
    agents: Vec<AgentDirectoryRecord>,
) -> Result<()> {
    catalog
        .mutate_document(move |document| {
            document.sessions = sessions;
            document.agents = agents;
            true
        })
        .await
}
