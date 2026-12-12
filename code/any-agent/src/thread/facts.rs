//! Current runtime facts, projected by hosts and keyed by stable source identity.
//!
//! Current facts retain one value per source. Model-visible snapshots append on change so an
//! already observed prefix stays immutable until explicit context replacement.
use super::*;
use crate::context::ContextRecords;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

impl Owner {
    pub(super) fn queue_runtime_facts(
        &mut self,
        facts: Vec<RuntimeFact>,
    ) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        let mut sources = BTreeSet::new();
        if facts
            .iter()
            .any(|fact| fact.source_id.is_empty() || !sources.insert(&fact.source_id))
        {
            return Err(ThreadError::InvalidContext);
        }
        for fact in facts {
            self.pending_runtime_facts
                .insert(fact.source_id.clone(), fact);
        }
        Ok(())
    }

    pub(super) fn apply_pending_runtime_facts(&mut self) -> Result<(), ThreadError> {
        if !self.pending_runtime_facts.is_empty() {
            self.patch_runtime_facts(self.pending_runtime_facts.values().cloned().collect())?;
            self.pending_runtime_facts.clear();
        }
        Ok(())
    }

    pub(super) fn patch_runtime_facts(
        &mut self,
        facts: Vec<RuntimeFact>,
    ) -> Result<ContextSnapshot, ThreadError> {
        if !self.pending.is_empty() {
            return Err(ThreadError::PendingTools);
        }
        let context = stage_fact_changes(&mut self.state, facts)?;
        self.publish()?;
        Ok(context)
    }

    pub(super) fn update_facts(
        &mut self,
        facts: Vec<RuntimeFact>,
    ) -> Result<ContextSnapshot, ThreadError> {
        if !self.pending.is_empty() {
            return Err(ThreadError::PendingTools);
        }
        let context = stage_facts(&mut self.state, facts)?;
        self.publish()?;
        Ok(context)
    }
}

pub(super) fn stage_fact_changes(
    state: &mut ThreadSnapshot,
    changes: Vec<RuntimeFact>,
) -> Result<ContextSnapshot, ThreadError> {
    let mut sources = BTreeSet::new();
    let mut merged = state
        .runtime_facts
        .iter()
        .map(|fact| (fact.source_id.clone(), fact.clone()))
        .collect::<BTreeMap<_, _>>();
    for fact in changes {
        if fact.source_id.is_empty() || !sources.insert(fact.source_id.clone()) {
            return Err(ThreadError::InvalidContext);
        }
        merged.insert(fact.source_id.clone(), fact);
    }
    stage_facts(state, merged.into_values().collect())
}

pub(super) fn stage_facts(
    state: &mut ThreadSnapshot,
    facts: Vec<RuntimeFact>,
) -> Result<ContextSnapshot, ThreadError> {
    if state.lifecycle != ThreadLifecycle::Open {
        return Err(ThreadError::Closed);
    }
    let next = complete_facts(&state.runtime_facts, facts)?;
    let revision = state
        .context
        .revision
        .checked_add(1)
        .ok_or(ThreadError::RevisionExhausted)?;
    let records = &mut state.context.records;
    let previous_len = records.len();
    restore_facts(records, &next, revision, previous_len);
    if records.len() != previous_len {
        state.context.revision = revision;
    }
    state.runtime_facts = next.into();
    Ok(state.context.clone())
}

pub(super) fn complete_facts(
    current: &[RuntimeFact],
    facts: impl IntoIterator<Item = RuntimeFact>,
) -> Result<Vec<RuntimeFact>, ThreadError> {
    let mut next = BTreeMap::new();
    for fact in facts {
        if fact.source_id.is_empty() || next.insert(fact.source_id.clone(), fact).is_some() {
            return Err(ThreadError::InvalidContext);
        }
    }
    // An omitted known source is a cleared fact, kept as a tombstone for rewind/compaction.
    for old in current {
        next.entry(old.source_id.clone())
            .or_insert_with(|| RuntimeFact {
                source_id: old.source_id.clone(),
                content: Vec::new(),
            });
    }
    Ok(next.into_values().collect())
}

/// Restore before the frozen input, which is not part of the confirmed fact history.
/// Each source is unique. One reverse pass finds all prior values in the shared prefix.
pub(super) fn restore_facts(
    records: &mut ContextRecords,
    facts: &[RuntimeFact],
    revision: u64,
    before: usize,
) {
    if facts.is_empty() {
        return;
    }
    let mut missing = facts
        .iter()
        .enumerate()
        .map(|(index, fact)| (fact.source_id.as_str(), index))
        .collect::<BTreeMap<_, _>>();
    let mut previous = vec![None; facts.len()];
    for (index, record) in records.iter().take(before).enumerate().rev() {
        if let ContextSource::RuntimeFact { source_id } = &record.source
            && let Some(slot) = missing.remove(source_id.as_str())
        {
            previous[slot] = Some(index);
            if missing.is_empty() {
                break;
            }
        }
    }
    let mut pos = before;
    for (fact, prior) in facts.iter().zip(previous) {
        if let Some(record) = changed_fact(records, prior, fact, revision) {
            records.insert(pos, record);
            pos += 1;
        }
    }
}

fn changed_fact(
    records: &ContextRecords,
    previous: Option<usize>,
    fact: &RuntimeFact,
    revision: u64,
) -> Option<ContextRecord> {
    let content = if fact.content.is_empty() {
        Cow::Owned(vec![ContextContent::Text {
            text: Arc::from(
                "This source has no active facts. Previously supplied facts from this source are no longer current.",
            ),
        }])
    } else {
        Cow::Borrowed(fact.content.as_slice())
    };
    if previous.is_some_and(|index| records[index].content.as_slice() == content.as_ref()) {
        return None;
    }
    let source = ContextSource::RuntimeFact {
        source_id: fact.source_id.clone(),
    };
    let mut suffix = 0_u64;
    let id = loop {
        let id = format!("runtime:{revision}:{}:{suffix}", fact.source_id);
        if !records.contains_id(&id) {
            break id;
        }
        suffix += 1;
    };
    Some(ContextRecord {
        tool_data: Default::default(),
        tool_calls: Vec::new(),
        id,
        turn_id: None,
        source,
        content: content.into_owned(),
    })
}
