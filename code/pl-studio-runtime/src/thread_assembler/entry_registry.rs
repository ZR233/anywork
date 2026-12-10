//! Canonical live member index and frozen membership lookup.
use super::*;
use pl_studio_session::{MemberIdentity, MemberIndex};

/// 索引本身属于 `pl-studio-session`；runtime 只给它配上成员身份与关闭图。
pub(crate) type EntryRegistry = MemberIndex<AgentInstance>;

impl MemberIdentity for AgentInstance {
    fn agent_id(&self) -> &crate::AgentId {
        &self.identity.agent_id
    }

    fn parent_agent_id(&self) -> Option<&crate::AgentId> {
        self.identity.parent_agent_id.as_ref()
    }
}

/// 关闭图只属于 runtime：冻结成员、关闭目的与错误类型都在这里。
pub(crate) trait MemberClosing {
    fn close_targets(
        &self,
        root: &str,
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
    ) -> Result<Vec<(usize, String)>, ThreadAssemblyError>;
    fn close_dependencies(
        &self,
        root: &str,
        targets: &[(usize, String)],
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
        purpose: ClosePurpose,
    ) -> Result<BTreeMap<String, Vec<String>>, ThreadAssemblyError>;
}

impl MemberClosing for EntryRegistry {
    fn close_targets(
        &self,
        root: &str,
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
    ) -> Result<Vec<(usize, String)>, ThreadAssemblyError> {
        let mut targets = Vec::new();
        let identities = self
            .entries
            .keys()
            .map(String::as_str)
            .chain(members.iter().map(|member| member.thread_id.as_str()))
            .collect::<BTreeSet<_>>();
        for id in identities {
            let mut cursor = Some(id);
            let mut depth = 0;
            while let Some(current) = cursor {
                if current == root {
                    targets.push((depth, id.to_owned()));
                    break;
                }
                depth += 1;
                if depth > self.entries.len() + members.len() {
                    return Err(ThreadAssemblyError::Identity(id.to_owned()));
                }
                cursor = self
                    .entries
                    .get(current)
                    .and_then(|entry| EntryRegistry::membership_parent(&self.by_agent, entry))
                    .or_else(|| {
                        members
                            .iter()
                            .find(|member| member.thread_id == current)
                            .and_then(|member| member.parent_id.as_deref())
                    });
            }
        }
        Ok(targets)
    }

    fn close_dependencies(
        &self,
        root: &str,
        targets: &[(usize, String)],
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
        purpose: ClosePurpose,
    ) -> Result<BTreeMap<String, Vec<String>>, ThreadAssemblyError> {
        let live = targets
            .iter()
            .map(|(_, id)| id.as_str())
            .filter(|id| purpose == ClosePurpose::Delete || self.entries.contains_key(*id))
            .collect::<BTreeSet<_>>();
        let mut dependencies: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in &live {
            if *id == root {
                continue;
            }
            let mut cursor = *id;
            let mut seen = BTreeSet::new();
            loop {
                if !seen.insert(cursor) {
                    return Err(ThreadAssemblyError::Identity((*id).to_owned()));
                }
                let parent = self
                    .entries
                    .get(cursor)
                    .and_then(|entry| EntryRegistry::membership_parent(&self.by_agent, entry))
                    .or_else(|| {
                        members
                            .iter()
                            .find(|member| member.thread_id == cursor)
                            .and_then(|member| member.parent_id.as_deref())
                    })
                    .ok_or_else(|| ThreadAssemblyError::Identity((*id).to_owned()))?;
                if parent == root || live.contains(parent) {
                    dependencies
                        .entry(parent.to_owned())
                        .or_default()
                        .push((*id).to_owned());
                    break;
                }
                cursor = parent;
            }
        }
        Ok(dependencies)
    }
}
