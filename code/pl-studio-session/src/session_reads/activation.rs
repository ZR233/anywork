//! Domain decisions for explicit cold activation; factories perform the admitted work.
use std::collections::BTreeSet;

use anyhow::{Context, Result};
use pl_studio_protocol::AgentThreadIdentity;

use super::{SessionReads, read_catalog_member};
use crate::{
    AgentId, SessionId, ThreadAssemblyError, ThreadId,
    members::ThreadActivation,
    records::{ThreadRecord, ThreadVisibility},
};

/// An admitted Native activation in parent-first order, with the record used for recovery.
pub struct NativeActivationRoute {
    pub identity: ThreadActivation,
    pub record: ThreadRecord,
}

impl SessionReads<'_> {
    pub fn native_activation_identity(
        &self,
        id: &str,
    ) -> Result<ThreadActivation, ThreadAssemblyError> {
        let (agent, binding, parent_thread_id) = self
            .directory
            .agent_execution_identity(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        let activation = ThreadActivation {
            agent,
            binding,
            parent_thread_id,
        };
        activation.ensure_native()?;
        Ok(activation)
    }

    /// Read the original directory and saved association, rejecting cycles. The two
    /// host hooks use the existing table: query readiness, or reserve an ACP address
    /// while walking. Neither hook opens an ACP peer or reads its history.
    pub fn native_activation_route(
        &self,
        requested: ThreadActivation,
        native_ready: impl Fn(&str) -> bool,
        retain_acp_address: impl Fn(&AgentThreadIdentity) -> Result<(), ThreadAssemblyError>,
    ) -> Result<Vec<NativeActivationRoute>> {
        let mut ancestry = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = requested.id().to_owned();
        loop {
            anyhow::ensure!(seen.insert(cursor.clone()), "cyclic Thread ancestry");
            let member = self
                .directory
                .directory_member(&cursor)?
                .or(read_catalog_member(self.storage, &cursor)?)
                .context("activation directory member is missing")?;
            if !member.is_native() {
                let identity = AgentThreadIdentity {
                    session_id: SessionId::new(member.session.session_id)?,
                    agent_id: AgentId::new(member.agent.agent_id)?,
                    parent_agent_id: member.agent.parent_agent_id.map(AgentId::new).transpose()?,
                    thread_id: ThreadId::new(member.agent.thread_id)?,
                };
                retain_acp_address(&identity)?;
                if let Some(parent) = member.parent_thread_id {
                    cursor = parent;
                    continue;
                }
                break;
            }
            if native_ready(&cursor) {
                break;
            }
            let record = self.require_directory_thread(&cursor)?;
            // Reject a denied target before materializing its ancestry.
            if cursor == requested.id() {
                self.require_member_read(&record.id, &record.workspace_id)?;
            }
            anyhow::ensure!(
                record.visibility == ThreadVisibility::Active,
                "archived Thread cannot be activated for execution"
            );
            let parent = record.parent_thread_id.clone();
            let identity = if record.id == requested.id() {
                requested.clone()
            } else {
                self.native_activation_identity(&record.id)?
            };
            ancestry.push(NativeActivationRoute { identity, record });
            let Some(parent) = parent else {
                break;
            };
            cursor = parent;
        }
        ancestry.reverse();
        Ok(ancestry)
    }
}
