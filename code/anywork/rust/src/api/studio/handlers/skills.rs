use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::convert::runtime::{bridge_skill_search_result, bridge_skills_state};
use crate::api::studio::types::{BridgeError, BridgeSkillSearchResult, BridgeSkillsStateSnapshot};

pub async fn read_skills_state(
    workspace_id: String,
) -> Result<BridgeSkillsStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_skills_state(
        bridge.studio.skills().read_state(&workspace_id).await,
    ))
}

pub async fn discover_skills(
    workspace_id: String,
) -> Result<BridgeSkillsStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_skills_state(
        bridge.studio.skills().discover(&workspace_id).await?.into(),
    ))
}

pub async fn search_skills(
    workspace_id: String,
    query: String,
    limit: u32,
) -> Result<BridgeSkillSearchResult, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_skill_search_result(
        bridge
            .studio
            .skills()
            .search(&workspace_id, &query, limit as usize)
            .await?,
    ))
}
