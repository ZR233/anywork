//! Maintenance-only decoding of schema-1 and schema-2 agent close records.
use anyhow::{Result, ensure};
use pl_studio_storage::agent_close::{AgentCloseRecord, validate_embedded_lease};
use pl_studio_storage::studio_objects::{PersistedStudioObject, decode_object, studio_object};
use pl_studio_storage::worktree_lease::WorktreeLease;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder};

#[cfg(feature = "product-state-migration")]
use any_agent::context::content_hash;
#[cfg(feature = "product-state-migration")]
use pl_tool::collaboration::control::AgentWorktreeCleanup;
#[cfg(feature = "product-state-migration")]
use sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel};
#[cfg(feature = "product-state-migration")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "product-state-migration")]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CloseV1 {
    agent_id: String,
    parent_id: String,
    root_id: String,
    #[serde(rename(serialize = "workspaceId", deserialize = "projectId"))]
    project_id: String,
    revision: u64,
    force: bool,
    worktree: Option<BindingV1>,
    git: Option<GrantV1>,
    execution_closed: bool,
    worktree_cleanup: AgentWorktreeCleanup,
    error: Option<pl_studio_protocol::StateError>,
}

#[cfg(feature = "product-state-migration")]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BindingV1 {
    lease: LeaseV1,
    identity: serde_json::Value,
}

#[cfg(feature = "product-state-migration")]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GrantV1 {
    delivery: serde_json::Value,
    expected_head: String,
    expected_common_dir: String,
    removal_started: bool,
}

#[cfg(feature = "product-state-migration")]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LeaseV1 {
    revision: u64,
    state: String,
    owner_kind: String,
    owner_thread_id: String,
    root_thread_id: String,
    #[serde(rename(serialize = "workspaceId", deserialize = "projectId"))]
    project_id: String,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
    #[serde(skip_serializing)]
    branch: String,
    base_commit: String,
    #[serde(default, skip_serializing)]
    restore_authorized_at: Option<i64>,
}

/// The official migration runner supplies one transaction for all records and its completion row.
/// Unknown versions, payload hashes, owners and semantic conflicts fail the whole named step.
///
/// Every decoded record — current schema and upgraded legacy rows alike — is checked with the
/// host's physical lease rule before this step may write anything, so a bad row fails the whole
/// named migration instead of committing a half-upgraded object set.
pub async fn upgrade_bindings(
    db: &impl ConnectionTrait,
    validate_lease: fn(&WorktreeLease) -> Result<()>,
) -> Result<()> {
    let leases = studio_object::Entity::find()
        .filter(studio_object::Column::ObjectKind.eq(WorktreeLease::OBJECT_KIND))
        .all(db)
        .await?;
    for row in leases {
        let version = row.schema_version;
        let row = crate::worktree_lease::normalize_historical_row::<WorktreeLease>(row)?;
        let lease = decode_object::<WorktreeLease>(row.clone())?;
        validate_lease(&lease)?;
        #[cfg(feature = "product-state-migration")]
        if version != row.schema_version {
            let mut model = row.into_active_model();
            model.reset(studio_object::Column::PayloadJson);
            model.reset(studio_object::Column::PayloadHash);
            model.reset(studio_object::Column::SchemaVersion);
            model.update(db).await?;
        }
        #[cfg(not(feature = "product-state-migration"))]
        ensure!(version == row.schema_version, "maintenance required");
    }
    let rows = studio_object::Entity::find()
        .filter(studio_object::Column::ObjectKind.eq(AgentCloseRecord::OBJECT_KIND))
        .order_by_asc(studio_object::Column::OwnerKind)
        .order_by_asc(studio_object::Column::OwnerId)
        .all(db)
        .await?;
    for row in rows {
        ensure!(
            row.owner_kind == AgentCloseRecord::OWNER_KIND,
            "agent close migration owner-kind conflict"
        );
        if row.schema_version == AgentCloseRecord::SCHEMA_VERSION {
            let record = decode_object::<AgentCloseRecord>(row)?;
            validate_embedded_lease(&record, validate_lease)?;
            continue;
        }
        ensure!(
            matches!(row.schema_version, 1..=3),
            "unknown agent close object version {}",
            row.schema_version
        );
        #[cfg(not(feature = "product-state-migration"))]
        anyhow::bail!(
            "agent close {} requires product state maintenance (schema {})",
            row.owner_id,
            row.schema_version
        );
        #[cfg(feature = "product-state-migration")]
        upgrade_one(db, row, validate_lease).await?;
    }
    Ok(())
}

#[cfg(feature = "product-state-migration")]
async fn upgrade_one(
    db: &impl ConnectionTrait,
    mut row: studio_object::Model,
    validate_lease: fn(&WorktreeLease) -> Result<()>,
) -> Result<()> {
    ensure!(
        content_hash(row.payload_json.as_bytes()) == row.payload_hash,
        "agent close {} hash mismatch before binding migration",
        row.owner_id
    );
    let mut value: serde_json::Value = if row.schema_version == 3 {
        serde_json::from_str(&row.payload_json)?
    } else if row.schema_version == 1 {
        let old: CloseV1 = serde_json::from_str(&row.payload_json)?;
        if let Some(binding) = &old.worktree {
            ensure!(
                !binding.lease.branch.trim().is_empty(),
                "schema-1 close lease branch is empty"
            );
            // Retiring these fields grants neither deletion nor rebuild authority.
            let _retired_restore_grant = binding.lease.restore_authorized_at;
        }
        serde_json::to_value(old)?
    } else {
        // Schema 2 already retired branch identity, but still froze projectId at the two
        // ownership positions. Do not recursively rename opaque values or other project facts.
        let mut old: serde_json::Value = serde_json::from_str(&row.payload_json)?;
        rename_owner(
            old.as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("invalid close V2"))?,
        )?;
        if let Some(lease) = old.pointer_mut("/worktree/lease") {
            rename_owner(
                lease
                    .as_object_mut()
                    .ok_or_else(|| anyhow::anyhow!("invalid close V2 lease"))?,
            )?;
        }
        old
    };
    if let Some(lease) = value.pointer_mut("/worktree/lease") {
        crate::worktree_lease::add_git_phase(lease)?;
    }
    let cleanup: AgentWorktreeCleanup = serde_json::from_value(value["worktreeCleanup"].clone())?;
    if let Some(grant) = value
        .get_mut("git")
        .and_then(serde_json::Value::as_object_mut)
    {
        ensure!(
            !grant.contains_key("phase"),
            "conflicting historical removal phase"
        );
        let started = grant
            .remove("removalStarted")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| anyhow::anyhow!("missing legacy removal flag"))?;
        let phase = if cleanup.is_terminal() {
            "complete"
        } else if started {
            "legacyUnknown"
        } else {
            "preflight"
        };
        grant.insert("phase".into(), phase.into());
    }
    let dto: AgentCloseRecord = serde_json::from_value(value)?;
    let payload = serde_json::to_string(&dto)?;
    row.payload_json = payload.clone();
    row.payload_hash = content_hash(payload.as_bytes());
    row.schema_version = AgentCloseRecord::SCHEMA_VERSION;
    // This checks the unchanged row revision and ID as well as all current binding/grant facts.
    let record = decode_object::<AgentCloseRecord>(row.clone())?;
    validate_embedded_lease(&record, validate_lease)?;
    let mut active = row.into_active_model();
    active.payload_json = Set(payload.clone());
    active.payload_hash = Set(content_hash(payload.as_bytes()));
    active.schema_version = Set(AgentCloseRecord::SCHEMA_VERSION);
    // Keep updated_at, revision, force, results, errors, all IDs unchanged.
    active.update(db).await?;
    Ok(())
}

#[cfg(feature = "product-state-migration")]
fn rename_owner(object: &mut serde_json::Map<String, serde_json::Value>) -> Result<()> {
    ensure!(
        !object.contains_key("workspaceId"),
        "conflicting close V2 ownership fields"
    );
    let id = object
        .remove("projectId")
        .ok_or_else(|| anyhow::anyhow!("missing close V2 projectId"))?;
    object.insert("workspaceId".into(), id);
    Ok(())
}
