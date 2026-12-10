//! Close order frozen from the original live index and canonical Storage identities.
use super::EntryRegistry;
use crate::ThreadAssemblyError;
use pl_studio_storage::{ClosePurpose, thread_preparation::PreparationIdentity};
use std::collections::{BTreeMap, BTreeSet};

impl EntryRegistry {
    pub fn close_targets(
        &self,
        root: &str,
        members: &[PreparationIdentity],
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
                    .and_then(|entry| self.membership_parent(entry))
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

    pub fn close_dependencies(
        &self,
        root: &str,
        targets: &[(usize, String)],
        members: &[PreparationIdentity],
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
                    .and_then(|entry| self.membership_parent(entry))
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
