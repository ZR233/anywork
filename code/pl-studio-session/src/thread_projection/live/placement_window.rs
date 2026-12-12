//! Canonical placement, versions and retained execution payloads.
use super::{
    LIVE_ITEM_WINDOW, ProjectionError,
    memory_budget::{RETAINED_ENTRY_OVERHEAD, RetainedBytes},
    preview_cache::PreviewCache,
};
use crate::{ExecutionItem, ExecutionShape, ThreadRawItem};
use any_agent::thread::{ThreadSnapshot, TurnState};
use pl_studio_storage::history_order::ExecutionOrderIndex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Retained bytes of one placement fact keyed by its identity, its fixed entry shell included.
fn fact_bytes(id: &str, fact: &Fact) -> u64 {
    (id.len() as u64)
        .saturating_add(fact.turn_id.len() as u64)
        .saturating_add(RETAINED_ENTRY_OVERHEAD)
}

/// Retained bytes of one content-version entry keyed by its identity.
fn revision_bytes(id: &str) -> u64 {
    (id.len() as u64).saturating_add(RETAINED_ENTRY_OVERHEAD)
}

/// Ordinal, revision and creation stamp of one identity the projection has already published.
///
/// A later revision of the same identity is stamped from this instead of a storage lookup. The body
/// itself is only kept while it can still change, so this metadata is what makes "release the
/// process body" safe without losing the identity's canonical placement.
#[derive(Debug, Clone)]
pub(super) struct Fact {
    pub(super) ordinal: u64,
    pub(super) revision: u64,
    pub(super) created_at: i64,
    pub(super) turn_id: String,
}

impl Fact {
    /// Stand-in payload for an identity whose body left the live window.
    ///
    /// The projection only reads placement metadata and identity presence from it; a projection
    /// that needs the released body itself (re-projecting a pruned tool call) fails closed instead
    /// of inventing content.
    fn placeholder(&self, id: &str, thread_id: &str) -> ExecutionItem {
        ExecutionItem::new(
            id.to_owned(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.to_owned()),
                turn_id: std::borrow::Cow::Owned(self.turn_id.clone()),
                ordinal: self.ordinal,
                revision: self.revision,
                created_at: self.created_at,
                updated_at: self.created_at,
            },
            ExecutionShape::Raw(ThreadRawItem::stored(
                Vec::new(),
                "This item's body is no longer resident in the live window.",
                self.created_at,
            )),
        )
    }
}

#[derive(Default)]
pub(super) struct PlacementWindow {
    items: BTreeMap<String, ExecutionItem>,
    facts: BTreeMap<String, Fact>,
    // One content counter per identity, independent of effect sequence.
    revisions: BTreeMap<String, u64>,
    items_bytes: u64,
    facts_bytes: u64,
    revisions_bytes: u64,
    order_index: Option<Arc<ExecutionOrderIndex>>,
    // The Core keeps a running Turn's admitted calls and attempts until that Turn
    // leaves Current. Recheck only changed facts and identities without that guarantee.
    running: BTreeSet<String>,
    recheck: BTreeSet<String>,
}

impl RetainedBytes for PlacementWindow {
    fn retained_bytes(&self) -> u64 {
        self.recheck
            .iter()
            .chain(&self.running)
            .fold(self.items_bytes, |bytes, id| {
                bytes.saturating_add(revision_bytes(id))
            })
            .saturating_add(self.facts_bytes)
            .saturating_add(self.revisions_bytes)
    }
}

impl Drop for PlacementWindow {
    fn drop(&mut self) {
        if let Some(index) = &self.order_index {
            // The original fact owner is leaving. Pending saves and real live
            // sources keep their own protection after these references retire.
            let removed = std::mem::take(&mut self.facts).into_keys().collect();
            index.retain::<()>(&BTreeMap::new(), removed);
        }
    }
}

impl PlacementWindow {
    pub(super) fn bind(&mut self, index: Arc<ExecutionOrderIndex>) {
        self.order_index = Some(index);
    }

    pub(super) fn items(&self) -> &BTreeMap<String, ExecutionItem> {
        &self.items
    }

    pub(super) fn has_fact(&self, id: &str) -> bool {
        self.facts.contains_key(id)
    }

    pub(super) fn has_assignment(&self, id: &str) -> bool {
        self.order_index
            .as_ref()
            .is_some_and(|index| index.assigned(id).is_some())
    }

    pub(super) fn revision(&self, id: &str) -> u64 {
        self.revisions.get(id).copied().unwrap_or(0)
    }

    pub(super) fn completion_exists(&self, id: &str) -> Result<bool, ProjectionError> {
        Ok(self.order_index_of()?.is_sealed(id))
    }

    /// Raises the content-version baseline to the lower bound of the known canonical facts.
    ///
    /// The content version is each identity's own monotonic fact, not a property of this cache: when
    /// an identity was evicted from the retained window, or the projection was re-seeded and meets it
    /// again, the canonical payload resolved back already carries its version and this projection must
    /// continue from it. Restarting at 1 would be lower than the persisted old version, and the shared
    /// session would ignore the frame as stale.
    ///
    /// An identity already resident in `self.items` is left alone: while this projection holds it, its
    /// own counter is the session's authoritative baseline, and re-applying an external version would
    /// only jump it into another version domain. The ordinary path therefore never re-reads storage;
    /// only a cold identity resolved from a placement fact is raised here.
    pub(super) fn adopt_revisions(&mut self, existing: &BTreeMap<String, ExecutionItem>) {
        for (id, item) in existing {
            if item.revision == 0 || self.items.contains_key(id) {
                continue;
            }
            self.raise_revision(id, item.revision);
        }
    }

    /// Advances and returns one identity's new content version.
    pub(super) fn bump_content_revision(&mut self, id: &str) -> u64 {
        let next = self
            .revisions
            .get(id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        self.raise_revision(id, next);
        next
    }

    /// Raises one identity's content-version baseline, keeping the retained-byte estimate in step.
    ///
    /// Inserting an identity's first version also inserts its charged entry, so the running total
    /// follows the table exactly; raising a version the identity already had does not change the
    /// entry's size.
    pub(super) fn raise_revision(&mut self, id: &str, version: u64) {
        match self.revisions.get_mut(id) {
            Some(known) => {
                if version > *known {
                    *known = version;
                }
            }
            None => {
                self.recheck.insert(id.to_owned());
                self.revisions.insert(id.to_owned(), version);
                self.revisions_bytes = self.revisions_bytes.saturating_add(revision_bytes(id));
            }
        }
    }

    /// Resolve only facts still owned by this projection or its in-flight channel.
    pub(super) fn resolve(
        &self,
        thread: super::super::ProjectionSubject<'_>,
        ids: impl IntoIterator<Item = String>,
    ) -> BTreeMap<String, ExecutionItem> {
        ids.into_iter()
            .filter_map(|id| {
                let item = self
                    .items
                    .get(&id)
                    .cloned()
                    .or_else(|| {
                        self.facts
                            .get(&id)
                            .map(|fact| fact.placeholder(&id, thread.id))
                    })
                    .or_else(|| {
                        self.order_index
                            .as_ref()
                            .and_then(|index| index.pending_placement(&id))
                            .map(|stamp| {
                                ExecutionItem::new(
                                    id.clone(),
                                    crate::ItemStamp {
                                        thread_id: thread.id.into(),
                                        turn_id: stamp.turn_id.into(),
                                        ordinal: stamp.ordinal,
                                        revision: stamp.revision,
                                        created_at: stamp.created_at,
                                        updated_at: stamp.updated_at,
                                    },
                                    crate::ExecutionShape::Raw(crate::ThreadRawItem::stored(
                                        Vec::new(),
                                        "Pending execution body belongs to its prepared batch.",
                                        stamp.created_at,
                                    )),
                                )
                            })
                    });
                item.map(|item| (id, item))
            })
            .collect()
    }

    /// The channel-owned execution-order index explicitly bound to this projection.
    ///
    /// # Errors
    /// Fails when the owner has not bound execution history.
    pub(super) fn order_index_of(&self) -> Result<Arc<ExecutionOrderIndex>, ProjectionError> {
        self.order_index
            .clone()
            .ok_or_else(|| ProjectionError::History("execution history is not bound".into()))
    }

    /// Whether one identity is an execution fact this projection already knows to be terminal.
    ///
    /// This marker has the same active/pending lifetime as its execution placement. Frames from
    /// an ended source are rejected before this lookup, even after the marker was reclaimed.
    pub(super) fn identity_is_terminal(&self, id: &str) -> bool {
        self.order_index
            .as_ref()
            .is_some_and(|index| index.is_terminal(id))
    }

    /// Keeps the placement metadata of one identity that the projection may update later.
    pub(super) fn fact(&mut self, item: &ExecutionItem) {
        self.store_fact(
            item.id.clone(),
            Fact {
                ordinal: item.ordinal,
                revision: item.revision,
                created_at: item.created_at,
                turn_id: item.turn_id.clone(),
            },
        );
    }

    /// Stores one canonical body, keeping the retained-byte estimate in step.
    ///
    /// Replacing a body charges the difference instead of double counting it, so the running total
    /// stays the exact value [`LiveProjection::retained_bytes`] would compute from the table.
    pub(super) fn store_item(&mut self, item: ExecutionItem) {
        self.recheck.insert(item.id.clone());
        let next = item.retained_bytes();
        match self.items.insert(item.id.clone(), item) {
            Some(previous) => {
                self.items_bytes = self
                    .items_bytes
                    .saturating_sub(previous.retained_bytes())
                    .saturating_add(next);
            }
            None => self.items_bytes = self.items_bytes.saturating_add(next),
        }
    }

    /// Releases one canonical body, keeping the retained-byte estimate in step.
    pub(super) fn release_item(&mut self, id: &str) {
        if let Some(previous) = self.items.remove(id) {
            self.recheck.insert(id.to_owned());
            self.items_bytes = self.items_bytes.saturating_sub(previous.retained_bytes());
        }
    }

    /// Stores one placement fact, keeping the retained-byte estimate in step.
    pub(super) fn store_fact(&mut self, id: String, fact: Fact) {
        self.recheck.insert(id.clone());
        if !self.facts.contains_key(&id)
            && let Some(index) = &self.order_index
        {
            index.retain_reference(&id);
        }
        let next = fact_bytes(&id, &fact);
        let id_len = id.len() as u64;
        match self.facts.insert(id, fact) {
            Some(replaced) => {
                let replaced_bytes = id_len
                    .saturating_add(replaced.turn_id.len() as u64)
                    .saturating_add(RETAINED_ENTRY_OVERHEAD);
                self.facts_bytes = self
                    .facts_bytes
                    .saturating_sub(replaced_bytes)
                    .saturating_add(next);
            }
            None => self.facts_bytes = self.facts_bytes.saturating_add(next),
        }
    }

    pub(super) fn created_at(&self, id: &str, fallback: i64) -> i64 {
        self.facts.get(id).map_or(fallback, |fact| fact.created_at)
    }

    pub(super) fn retain(&mut self, refs: &References<'_>, previews: &mut PreviewCache) {
        if self.running != refs.running {
            // Turn retirement is the only operation that can invalidate a pinned
            // call or attempt. An epoch change creates a new PlacementWindow.
            self.recheck.extend(self.facts.keys().cloned());
            self.running.clone_from(&refs.running);
        }
        let mut removed = Vec::new();
        let mut optional = Vec::new();
        for id in std::mem::take(&mut self.recheck) {
            let Some(fact) = self.facts.get(&id) else {
                self.forget_fact(&id);
                continue;
            };
            let owner = refs.owner(&id);
            // A preview alone may disappear before its attempt ends. Keep it
            // in the work set so its revision is retired with the preview.
            if owner.is_some_and(|turn| refs.running.contains(turn)) && self.items.contains_key(&id)
            {
                continue;
            }
            if owner.is_none() && !refs.transient.contains(&id) {
                if !refs.live.contains(&fact.turn_id) {
                    self.forget_fact(&id);
                    removed.push(id);
                    continue;
                }
                optional.push((fact.ordinal, id.clone()));
                if self.items.get(&id).is_some_and(|item| {
                    item.state().is_terminal() && !matches!(item.state(), ExecutionShape::Tool(_))
                }) {
                    self.release_item(&id);
                }
            }
            if !self.items.contains_key(&id) && !previews.contains_key(&id) {
                self.forget_revision(&id);
            }
            self.recheck.insert(id);
        }
        // Required identities survive even outside the newest window. Compute
        // its exact boundary only when there is an optional identity to evict.
        if self.facts.len() > LIVE_ITEM_WINDOW && !optional.is_empty() {
            let mut placed = self
                .facts
                .iter()
                .map(|(id, fact)| (fact.ordinal, id.as_str()))
                .collect::<Vec<_>>();
            let cutoff = placed.len() - LIVE_ITEM_WINDOW;
            let (_, (ordinal, id), _) = placed.select_nth_unstable(cutoff);
            let oldest = (*ordinal, (*id).to_owned());
            for entry in optional {
                if entry < oldest {
                    self.forget_fact(&entry.1);
                    removed.push(entry.1);
                }
            }
        }
        previews.retain(|id| self.has_fact(id));
        if let Some(index) = &self.order_index {
            index.retain(&self.facts, removed);
        }
    }

    fn forget_revision(&mut self, id: &str) {
        if self.revisions.remove(id).is_some() {
            self.revisions_bytes = self.revisions_bytes.saturating_sub(revision_bytes(id));
        }
    }

    fn forget_fact(&mut self, id: &str) {
        if let Some(fact) = self.facts.remove(id) {
            self.facts_bytes = self.facts_bytes.saturating_sub(fact_bytes(id, &fact));
        }
        self.release_item(id);
        self.forget_revision(id);
        self.recheck.remove(id);
    }
}

/// References independent of a row's placement Turn (e.g. nested tools and
/// deliveries owed to another Turn). Query the immutable call ledger directly
/// instead of formatting every previous call ID after each result.
pub(super) struct References<'a> {
    state: &'a ThreadSnapshot,
    pub(super) live: BTreeSet<String>,
    running: BTreeSet<String>,
    transient: BTreeSet<String>,
}

impl References<'_> {
    fn owner(&self, id: &str) -> Option<&str> {
        if let Some(call) = super::super::order::business_id("tool", id) {
            let turn = self.state.live_calls.get(call)?;
            return self
                .state
                .turns
                .iter()
                .any(|t| t.turn_id == *turn)
                .then_some(turn);
        }
        let (prefix, channel) = id.rsplit_once(':')?;
        if !matches!(channel, "inference" | "reasoning" | "text") {
            return None;
        }
        let attempt = super::super::order::business_id("model", prefix)?;
        self.state
            .attempts
            .iter()
            .rev()
            .find(|a| a.attempt_id == attempt)
            .map(|a| a.turn_id.as_str())
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.transient.contains(id) || self.owner(id).is_some()
    }
}

pub(super) fn retained_identities(state: &ThreadSnapshot) -> References<'_> {
    let running = state
        .turns
        .iter()
        .filter(|turn| turn.state == TurnState::Running)
        .map(|turn| turn.turn_id.clone())
        .collect::<BTreeSet<_>>();
    let mut live = running.clone();
    if let Some(newest) = state.turns.last() {
        live.insert(newest.turn_id.clone());
    }
    let mut transient = state
        .tasks
        .values()
        .filter(|task| !task.status.is_terminal())
        .map(|task| super::super::order::tool_id(&task.call_id))
        .collect::<BTreeSet<_>>();
    transient.extend(state.inputs.iter().map(|record| record.input.id.clone()));
    transient.extend(
        state
            .inbox
            .iter()
            .map(|record| super::super::order::message_id(&record.message.id)),
    );
    transient.extend(state.interactions.values().filter_map(|record| {
        any_agent::tool::opaque::interaction_tool_call_id(&record.request.id)
            .map(super::super::order::tool_id)
    }));
    transient.extend(
        state
            .deliveries
            .iter()
            .map(|delivery| super::super::order::tool_id(&delivery.call_id)),
    );
    for turn in state
        .turns
        .iter()
        .filter(|turn| live.contains(&turn.turn_id))
    {
        transient.insert(super::super::order::turn_id(&turn.turn_id));
        if let Some(input_id) = &turn.input_id {
            transient.insert(input_id.clone());
        }
    }
    References {
        state,
        live,
        running,
        transient,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::TurnRecord;

    #[test]
    fn running_turn_keeps_old_calls_outside_the_optional_window_until_retirement() {
        let mut window = PlacementWindow::default();
        let mut previews = PreviewCache::default();
        let mut state = ThreadSnapshot {
            turns: [TurnRecord {
                elapsed_ms: None,
                input_id: None,
                turn_id: "turn".into(),
                state: TurnState::Running,
                model_steps: 1,
            }]
            .into(),
            ..Default::default()
        };
        let call = crate::thread_projection::order::tool_id("a:b");
        state.live_calls.insert("a:b".into(), "turn".into());
        let add = |window: &mut PlacementWindow, id: String, ordinal| {
            let fact = Fact {
                ordinal,
                revision: 1,
                created_at: 0,
                turn_id: "turn".into(),
            };
            window.store_item(fact.placeholder(&id, "thread"));
            window.raise_revision(&id, 1);
            window.store_fact(id, fact);
        };
        add(&mut window, call.clone(), 1);
        window.retain(&retained_identities(&state), &mut previews);
        add(&mut window, "old".into(), 2);
        for i in 0..LIVE_ITEM_WINDOW {
            add(&mut window, format!("item-{i}"), i as u64 + 3);
        }
        window.retain(&retained_identities(&state), &mut previews);
        assert!(!window.has_fact("old"));
        assert!(window.has_fact("item-0"));
        assert!(window.items().contains_key(&call));
        assert_eq!(window.revision(&call), 1);
        state.turns = Default::default();
        window.retain(&retained_identities(&state), &mut previews);
        assert!(!window.has_fact(&call));
        assert_eq!(window.retained_bytes(), 0);
    }
}
