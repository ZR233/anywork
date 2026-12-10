//! Frozen instruction snapshot envelopes, used only during explicit Current recovery.

use anyhow::{Context, Result};
use serde::{Deserialize, de::DeserializeOwned};

pub fn decode_legacy(content: &str) -> Result<LegacySnapshot> {
    serde_json::from_str(content).context("decode legacy instruction snapshot")
}

pub fn decode_previous<B, S, O>(content: &str) -> Result<PreviousInstructionSnapshot<B, S, O>>
where
    B: DeserializeOwned,
    S: DeserializeOwned,
    O: DeserializeOwned,
{
    serde_json::from_str(content).context("decode version-2 instruction snapshot")
}

pub fn decode_platform<T: DeserializeOwned>(content: &str) -> Result<T> {
    serde_json::from_str(content).context("decode version-3 instruction snapshot")
}

pub fn decode_metadata_less<A, S, B>(content: &str) -> Result<MetadataLessSnapshot<A, S, B>>
where
    A: DeserializeOwned,
    S: DeserializeOwned,
    B: DeserializeOwned,
{
    serde_json::from_str(content).context("decode metadata-less instruction snapshot")
}

/// Version-1 Mode recovery persisted an ID only, not the frozen definition.
pub fn decode_legacy_mode_id(
    content: &str,
) -> serde_json::Result<pl_studio_protocol::ThreadModeId> {
    serde_json::from_str(content)
}

/// Version 1 shape; only this migration boundary reads it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacySnapshot {
    pub base: LegacyBlock,
    #[serde(default)]
    pub developer: Vec<LegacyBlock>,
    #[serde(default)]
    pub user: Vec<LegacyBlock>,
}

/// Version 2 had the current block encoding but no frozen generic Agent shape.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(deserialize = "B: Deserialize<'de>, S: Deserialize<'de>, O: Deserialize<'de>"))]
pub struct PreviousInstructionSnapshot<B, S, O> {
    pub agent: PreviousAgentDefinitionIdentity<S, O>,
    pub base: B,
    #[serde(default)]
    pub developer: Vec<B>,
    #[serde(default)]
    pub user: Vec<B>,
}

/// Version-2 identity payload; it predates the frozen usage binding.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviousAgentDefinitionIdentity<S, O> {
    pub id: String,
    pub scope: S,
    pub revision: String,
    pub origin: O,
}

/// Versions 3 and 4 share the frozen Agent shape, but have no base metadata.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(deserialize = "A: Deserialize<'de>, S: Deserialize<'de>, B: Deserialize<'de>"))]
pub struct MetadataLessSnapshot<A, S, B> {
    pub agent: A,
    pub agent_shape: S,
    pub base: B,
    #[serde(default)]
    pub developer: Vec<B>,
    #[serde(default)]
    pub user: Vec<B>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacyBlock {
    pub source: LegacySource,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacySource {
    pub kind: LegacySourceKind,
    pub label: String,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LegacySourceKind {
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
