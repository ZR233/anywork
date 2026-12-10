//! Saved instruction snapshot migration.
//!
//! Version 1 recorded one execution-profile source for both the root Mode text and the child
//! Agent text. Recovery separates them by the saved Thread scope: a root snapshot keeps its
//! original Mode text as the Mode source, a child snapshot keeps its original Profile text as the
//! Agent source. Neither text is re-rendered from the current catalogs, so an upgraded session
//! never claims to use the newest role, and old bot sessions are not given the new channel
//! guidance. Missing or conflicting identities fail without rewriting the checkpoint.

use any_agent::context::OpaquePayload;
use any_agent::thread::ThreadSnapshot;
use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::agent::definition::{
    AgentDefinitionIdentity, AgentDefinitionOrigin, AgentDefinitionScope, AgentUsageBinding,
    VerifiedAgentIdentity,
};

use super::{
    AgentInstructionShape, BackendKind, InstructionBaseMetadata, InstructionBlock,
    InstructionSnapshot, InstructionSource, InstructionSourceKind, SNAPSHOT_FORMAT,
    SNAPSHOT_VERSION, snapshot,
};

/// The preceding snapshot schema did not freeze base render inputs separately.
const BASE_METADATA_LESS_VERSION: u32 = 4;
/// First generic identity version with a frozen Platform and positional user facts.
const PLATFORM_SNAPSHOT_VERSION: u32 = 3;
/// Previous generic identity version; its root Agent block count depended on a hard-coded ID.
const PREVIOUS_SNAPSHOT_VERSION: u32 = 2;
/// Instruction snapshot version that mixed Mode and child Profile role text.
const LEGACY_SNAPSHOT_VERSION: u32 = 1;

/// Upgrades a saved instruction snapshot to the current structure.
///
/// `identity` carries the facts verified for this Thread: it supplies the identity to freeze for
/// legacy payloads and validates every payload's frozen id, scope and origin/revision combination.
/// Current payloads are never rewritten, so a session keeps the built-in revision it was created
/// with. A saved Thread without any instruction snapshot fails instead of adopting an empty or
/// default role.
pub(crate) fn migrate_saved_representation(
    state: &mut ThreadSnapshot,
    identity: &VerifiedAgentIdentity,
    delegation_available: bool,
) -> Result<()> {
    let Some(record) = state.extensions.get_mut(super::INSTRUCTIONS_EXTENSION) else {
        bail!("saved Thread has no instruction snapshot; original checkpoint preserved");
    };
    if record.payload.format() != SNAPSHOT_FORMAT {
        bail!(
            "unsupported saved instruction snapshot format {}",
            record.payload.format()
        );
    }
    let version = record.payload.version();
    let snapshot = match version {
        SNAPSHOT_VERSION => {
            let snapshot = super::decode_snapshot(&record.payload)?;
            identity.validate(&snapshot.agent)?;
            return Ok(());
        }
        BASE_METADATA_LESS_VERSION | PLATFORM_SNAPSHOT_VERSION => {
            let snapshot = decode_metadata_less(&record.payload, delegation_available)?;
            identity.validate(&snapshot.agent)?;
            snapshot
        }
        PREVIOUS_SNAPSHOT_VERSION => {
            upgrade_previous_snapshot(&record.payload, identity, delegation_available)?
        }
        LEGACY_SNAPSHOT_VERSION => {
            upgrade_legacy_snapshot(&record.payload, identity, delegation_available)?
        }
        _ => bail!("unsupported saved instruction snapshot version {version}"),
    };
    record.payload = super::encode_snapshot(&snapshot)?;
    if version != BASE_METADATA_LESS_VERSION {
        // Older payloads used positional instruction facts. Version 4 already uses the
        // canonical layout; adding base metadata does not change its rendered context.
        migrate_context_sources(state, &snapshot);
    }
    Ok(())
}

/// The current context is a replay input. Historical requests and Core's saved in-flight state
/// remain intact. Positional sources must be replaced as a set because their ordinal can move.
fn migrate_context_sources(state: &mut ThreadSnapshot, snapshot: &InstructionSnapshot) {
    use any_agent::context::ContextSource;
    let is_instruction_fact = |source: &str| source.starts_with("studio.instructions:");
    let mut installed = false;
    let mut records = Vec::new();
    for record in state.context.records.iter() {
        let replace = match &record.source {
            ContextSource::Instruction | ContextSource::InstructionSnapshot { .. } => true,
            ContextSource::RuntimeFact { source_id } | ContextSource::Runtime { source_id } => {
                is_instruction_fact(source_id)
            }
            _ => false,
        };
        if replace {
            if !installed {
                records.extend(snapshot.context_records("upgraded"));
                installed = true;
            }
        } else {
            records.push(record.clone());
        }
    }
    state.context.records = records.into();
    state.runtime_facts = state
        .runtime_facts
        .iter()
        .filter(|fact| !is_instruction_fact(&fact.source_id))
        .cloned()
        .collect();
}

/// Remote project documents are supplied by the physical binding even for pre-upgrade Threads.
pub(crate) fn discard_frozen_remote_project_documents(state: &mut ThreadSnapshot) -> Result<()> {
    let record = state
        .extensions
        .get_mut(super::INSTRUCTIONS_EXTENSION)
        .context("missing saved instruction snapshot")?;
    let mut snapshot = super::decode_snapshot(&record.payload)?;
    let old_len = snapshot.user.len();
    snapshot
        .user
        .retain(|block| block.source.kind != InstructionSourceKind::ProjectDoc);
    if snapshot.user.len() != old_len {
        record.payload = super::encode_snapshot(&snapshot)?;
        migrate_context_sources(state, &snapshot);
    }
    Ok(())
}

/// Returns the saved Mode instruction text of a v1 through v5 snapshot.
///
/// This is the only place where Mode recovery reads a payload predating the current structure;
/// the ordinary decoders reject obsolete versions. A payload without a Mode source returns
/// `None`, and the caller decides whether that Mode can be recovered at all.
pub(crate) fn saved_mode_instruction(payload: &OpaquePayload) -> Result<Option<(String, String)>> {
    if payload.format() != SNAPSHOT_FORMAT {
        bail!(
            "unsupported saved instruction snapshot format {}",
            payload.format()
        );
    }
    match payload.version() {
        SNAPSHOT_VERSION | BASE_METADATA_LESS_VERSION | PLATFORM_SNAPSHOT_VERSION => {
            let snapshot = if payload.version() == SNAPSHOT_VERSION {
                super::decode_snapshot(payload)?
            } else {
                decode_metadata_less(payload, false)?
            };
            Ok(snapshot
                .developer
                .iter()
                .find(|block| block.source.kind == InstructionSourceKind::ModeDefinition)
                .map(|block| (block.source.label.clone(), block.content.clone())))
        }
        PREVIOUS_SNAPSHOT_VERSION => {
            let snapshot = decode_previous(payload, false)?;
            snapshot::validate_v2(&snapshot)?;
            Ok(snapshot
                .developer
                .iter()
                .find(|block| block.source.kind == InstructionSourceKind::ModeDefinition)
                .map(|block| (block.source.label.clone(), block.content.clone())))
        }
        LEGACY_SNAPSHOT_VERSION => {
            let legacy = decode_legacy(payload)?;
            Ok(legacy
                .developer
                .into_iter()
                .find(|block| block.source.kind == LegacySourceKind::ExecutionProfile)
                .map(|block| (block.source.label, block.content)))
        }
        version => bail!("unsupported saved instruction snapshot version {version}"),
    }
}

fn upgrade_legacy_snapshot(
    payload: &OpaquePayload,
    identity: &VerifiedAgentIdentity,
    delegation_available: bool,
) -> Result<InstructionSnapshot> {
    let legacy = decode_legacy(payload)?;
    let role_kind = match identity.scope() {
        AgentDefinitionScope::Root => InstructionSourceKind::ModeDefinition,
        AgentDefinitionScope::Child => InstructionSourceKind::AgentDefinition,
    };
    let base_kind = legacy
        .base
        .source
        .kind
        .current()
        .context("saved instruction base has no current source")?;
    let base = into_block(legacy.base, base_kind);
    let mut role_sources = 0_usize;
    let developer = legacy
        .developer
        .into_iter()
        .map(|block| {
            let kind = match block.source.kind.current() {
                Some(kind) => kind,
                None => {
                    role_sources += 1;
                    role_kind
                }
            };
            into_block(block, kind)
        })
        .collect::<Vec<_>>();
    if role_sources != 1 {
        bail!(
            "saved instructions must contain exactly one execution-profile source; found {role_sources}"
        );
    }
    let user = legacy
        .user
        .into_iter()
        .map(|block| {
            let kind = block
                .source
                .kind
                .current()
                .context("saved instruction user context has no current source")?;
            Ok(into_block(block, kind))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut snapshot = InstructionSnapshot {
        agent: identity.migrated_identity(),
        agent_shape: AgentInstructionShape::Absent,
        base_meta: migrated_base_metadata(&base, delegation_available),
        base,
        developer,
        user,
    };
    snapshot.agent_shape = AgentInstructionShape::from_agent_blocks(&snapshot.developer)?;
    snapshot::validate(&snapshot)?;
    Ok(snapshot)
}

fn upgrade_previous_snapshot(
    payload: &OpaquePayload,
    identity: &VerifiedAgentIdentity,
    delegation_available: bool,
) -> Result<InstructionSnapshot> {
    let mut snapshot = decode_previous(payload, delegation_available)?;
    snapshot::validate_v2(&snapshot)?;
    identity.validate_v2(&snapshot.agent)?;

    snapshot.agent.usage_binding = match identity {
        VerifiedAgentIdentity::GenericRoot => {
            AgentUsageBinding::LegacyUnspecifiedRoot { source_version: 2 }
        }
        VerifiedAgentIdentity::Child { .. } => AgentUsageBinding::Child,
    };
    if let VerifiedAgentIdentity::Child { origin, .. } = identity
        && snapshot.agent.origin == AgentDefinitionOrigin::Profile
        && *origin == AgentDefinitionOrigin::Builtin
    {
        // Version 2 represented system and user child definitions with the same Profile origin.
        // The frozen Profile snapshot distinguishes them without consulting the current catalog.
        snapshot.agent.origin = AgentDefinitionOrigin::Builtin;
    }

    snapshot.agent_shape = AgentInstructionShape::from_agent_blocks(&snapshot.developer)?;
    snapshot::validate(&snapshot)?;
    Ok(snapshot)
}

fn decode_previous(
    payload: &OpaquePayload,
    delegation_available: bool,
) -> Result<InstructionSnapshot> {
    let previous: PreviousInstructionSnapshot =
        serde_json::from_str(payload.content()).context("decode version-2 instruction snapshot")?;
    Ok(InstructionSnapshot {
        agent: AgentDefinitionIdentity {
            id: previous.agent.id,
            scope: previous.agent.scope,
            usage_binding: match previous.agent.scope {
                AgentDefinitionScope::Root => {
                    AgentUsageBinding::LegacyUnspecifiedRoot { source_version: 2 }
                }
                AgentDefinitionScope::Child => AgentUsageBinding::Child,
            },
            revision: previous.agent.revision,
            origin: previous.agent.origin,
        },
        agent_shape: AgentInstructionShape::Absent,
        base_meta: migrated_base_metadata(&previous.base, delegation_available),
        base: previous.base,
        developer: previous.developer,
        user: previous.user,
    })
}

fn decode_metadata_less(
    payload: &OpaquePayload,
    delegation_available: bool,
) -> Result<InstructionSnapshot> {
    let saved: MetadataLessSnapshot = serde_json::from_str(payload.content())
        .with_context(|| format!("decode version-{} instruction snapshot", payload.version()))?;
    let snapshot = InstructionSnapshot {
        agent: saved.agent,
        agent_shape: saved.agent_shape,
        base_meta: migrated_base_metadata(&saved.base, delegation_available),
        base: saved.base,
        developer: saved.developer,
        user: saved.user,
    };
    snapshot::validate(&snapshot)?;
    Ok(snapshot)
}

fn migrated_base_metadata(
    base: &InstructionBlock,
    delegation_available: bool,
) -> InstructionBaseMetadata {
    InstructionBaseMetadata {
        explicit_override: match base.source.kind {
            InstructionSourceKind::ConfigBaseOverride if !base.content.trim().is_empty() => {
                Some(super::ExplicitBaseOverride::Config(base.content.clone()))
            }
            InstructionSourceKind::ProfileBaseOverride if !base.content.trim().is_empty() => Some(
                super::ExplicitBaseOverride::LegacyProfile(base.content.clone()),
            ),
            _ => None,
        },
        legacy_role_guidance: true,
        delegation_available,
        backend: BackendKind::Native,
        protocol: None,
        catalog_revision: None,
    }
}

fn into_block(block: LegacyBlock, kind: InstructionSourceKind) -> InstructionBlock {
    InstructionBlock {
        source: InstructionSource {
            kind,
            label: block.source.label,
            path: block.source.path,
        },
        content: block.content,
    }
}

fn decode_legacy(payload: &OpaquePayload) -> Result<LegacySnapshot> {
    serde_json::from_str(payload.content()).context("decode legacy instruction snapshot")
}

/// Version 1 shape; only this migration boundary reads it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacySnapshot {
    base: LegacyBlock,
    #[serde(default)]
    developer: Vec<LegacyBlock>,
    #[serde(default)]
    user: Vec<LegacyBlock>,
}

/// Versions 3 and 4 share the frozen Agent shape, but have no base metadata.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MetadataLessSnapshot {
    agent: AgentDefinitionIdentity,
    agent_shape: AgentInstructionShape,
    base: InstructionBlock,
    #[serde(default)]
    developer: Vec<InstructionBlock>,
    #[serde(default)]
    user: Vec<InstructionBlock>,
}

/// Version 2 had the current block encoding but no frozen generic Agent shape.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviousInstructionSnapshot {
    agent: PreviousAgentDefinitionIdentity,
    base: InstructionBlock,
    #[serde(default)]
    developer: Vec<InstructionBlock>,
    #[serde(default)]
    user: Vec<InstructionBlock>,
}

/// Version-2 identity payload; it predates the frozen usage binding.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviousAgentDefinitionIdentity {
    id: String,
    scope: AgentDefinitionScope,
    revision: String,
    origin: AgentDefinitionOrigin,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyBlock {
    source: LegacySource,
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacySource {
    kind: LegacySourceKind,
    label: String,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum LegacySourceKind {
    BuiltInBase,
    ModelBase,
    ConfigBaseOverride,
    ProfileBaseOverride,
    /// The mixed Mode/child-Profile role source that the current structure splits apart.
    ExecutionProfile,
    DelegationPreference,
    Platform,
    ConfigDeveloper,
    ProfileDeveloper,
    Skills,
    ToolGroup,
    SubagentConstraint,
    SubagentForce,
    ConfigUser,
    ProfileUser,
    ProjectDoc,
    WorkspaceFallback,
    SkillInvocation,
    SkillSuggestions,
}

impl LegacySourceKind {
    /// Maps a legacy source that has no special handling; `None` is the mixed role source.
    fn current(self) -> Option<InstructionSourceKind> {
        Some(match self {
            Self::ExecutionProfile => return None,
            Self::DelegationPreference => InstructionSourceKind::DelegationPreference,
            Self::BuiltInBase => InstructionSourceKind::BuiltInBase,
            Self::ModelBase => InstructionSourceKind::ModelBase,
            Self::ConfigBaseOverride => InstructionSourceKind::ConfigBaseOverride,
            Self::ProfileBaseOverride => InstructionSourceKind::ProfileBaseOverride,
            Self::Platform => InstructionSourceKind::Platform,
            Self::ConfigDeveloper => InstructionSourceKind::ConfigDeveloper,
            Self::ProfileDeveloper => InstructionSourceKind::ProfileDeveloper,
            Self::Skills => InstructionSourceKind::Skills,
            Self::ToolGroup => InstructionSourceKind::ToolGroup,
            Self::SubagentConstraint => InstructionSourceKind::SubagentConstraint,
            Self::SubagentForce => InstructionSourceKind::SubagentForce,
            Self::ConfigUser => InstructionSourceKind::ConfigUser,
            Self::ProfileUser => InstructionSourceKind::ProfileUser,
            Self::ProjectDoc => InstructionSourceKind::ProjectDoc,
            Self::WorkspaceFallback => InstructionSourceKind::WorkspaceFallback,
            Self::SkillInvocation => InstructionSourceKind::SkillInvocation,
            Self::SkillSuggestions => InstructionSourceKind::SkillSuggestions,
        })
    }
}
