//! Owner-local live model/tool/compaction stream diffing.
use super::*;
use crate::model::{
    AggregateChannel, ContentBaseline, ContentIncrement, ModelProgress, ModelRecoveryStatus,
    ObservedPart, ObservedPartIdentity, ObservedPartKind,
};
use std::collections::BTreeMap;

/// Ephemeral realtime event emitted by the serial Thread owner (never persisted verbatim).
#[derive(Debug, Clone)]
pub enum CoreLiveEvent {
    TextStreamStarted {
        attempt_id: String,
        item_id: String,
        generation: u32,
    },
    TextStreamDelta {
        attempt_id: String,
        item_id: String,
        generation: u32,
        text: String,
        replace: bool,
    },
    TextStreamEnded {
        attempt_id: String,
        item_id: String,
        generation: u32,
    },
    ReasoningDelta {
        attempt_id: String,
        item_id: String,
        generation: u32,
        text: String,
        replace: bool,
        is_summary: bool,
    },
    /// Observation of a tool's confirmed execution target or text output.
    ToolProgress {
        task_id: String,
        call_id: String,
        tool_id: String,
        progress: crate::model::ToolProgress,
    },
    CompactionStarted {
        turn_id: Option<String>,
        revision: u64,
        manual: bool,
    },
    ModelRecovery {
        attempt_id: String,
        status: ModelRecoveryStatus,
    },
    ModelRecoveryCleared {
        attempt_id: String,
    },
    /// Owner's live execution or the empty state at a subscription baseline.
    RunActivity {
        execution: Option<ActiveExecution>,
    },
    /// The named live execution has relinquished its foreground scope.
    ExecutionEnded {
        execution_id: String,
    },
}

/// Only the serial owner writes these changes. A terminal sample outlives
/// its receiver until the last delta has been projected.
#[derive(Debug, Default)]
pub(super) struct PendingEvents {
    pub live: Vec<CoreLiveEvent>,
    pub tools: std::collections::BTreeSet<String>,
    pub terminal: Option<crate::model::ActiveModelProgress>,
    pub commit: Option<CommitSummary>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CommitSummary {
    pub has_tool_calls: bool,
}

impl From<&ThreadEffectBatch> for CommitSummary {
    fn from(effect: &ThreadEffectBatch) -> Self {
        Self {
            has_tool_calls: effect.attempt.as_ref().is_some_and(|step| {
                matches!(&step.outcome, AttemptOutcome::Committed(output) if !output.tool_calls.is_empty())
            }),
        }
    }
}

impl PendingEvents {
    pub fn project(
        mut self,
        view: &ThreadSnapshot,
        tracker: &mut ModelProgressTracker,
    ) -> Vec<CoreLiveEvent> {
        for id in self.tools {
            if let Some(event) = tool_event(view, &id) {
                self.live.push(event);
            }
        }
        if let Some(model) = self.terminal {
            tracker.observe(&model.attempt_id, &model.progress, &mut self.live);
            tracker.clear(&mut self.live);
        }
        if let Some(model) = &view.model_progress {
            tracker.observe(&model.attempt_id, &model.progress, &mut self.live);
        } else {
            tracker.clear(&mut self.live);
        }
        self.live
    }
}

pub(super) fn tool_event(view: &ThreadSnapshot, id: &str) -> Option<CoreLiveEvent> {
    let task = view.tasks.get(id)?;
    Some(CoreLiveEvent::ToolProgress {
        task_id: id.to_owned(),
        call_id: task.call_id.clone(),
        tool_id: task.tool_id.clone(),
        progress: view.tool_progress.get(id)?.clone(),
    })
}

/// Tracks live `ModelProgress` snapshots per attempt using prefix-chain baselines.
#[derive(Debug, Default)]
pub(super) struct ModelProgressTracker {
    attempt_id: Option<String>,
    generation: u32,
    active_text: BTreeMap<String, ContentBaseline>,
    active_reasoning: BTreeMap<String, ContentBaseline>,
    last_recovery: Option<ModelRecoveryStatus>,
}

impl ModelProgressTracker {
    /// Seed against the last published cut on the first observed update. Do
    /// not materialize the old text just to discard it.
    pub(super) fn from_view(view: &ThreadSnapshot) -> Self {
        let mut tracker = Self::default();
        if let Some(model) = &view.model_progress {
            tracker.track(&model.attempt_id, &model.progress, &mut Vec::new(), true);
        }
        tracker
    }

    pub(super) fn clear(&mut self, events: &mut Vec<CoreLiveEvent>) {
        if self.attempt_id.is_some() {
            self.emit_end_all(events);
        }
    }

    fn emit_end_all(&mut self, events: &mut Vec<CoreLiveEvent>) {
        let Some(attempt_id) = self.attempt_id.take() else {
            return;
        };
        let generation = self.generation;
        for item_id in std::mem::take(&mut self.active_text).into_keys() {
            events.push(CoreLiveEvent::TextStreamEnded {
                attempt_id: attempt_id.clone(),
                item_id,
                generation,
            });
        }
        self.active_reasoning.clear();
        if self.last_recovery.take().is_some() {
            events.push(CoreLiveEvent::ModelRecoveryCleared { attempt_id });
        }
        self.generation = 0;
    }

    pub(super) fn observe(
        &mut self,
        attempt_id: &str,
        progress: &ModelProgress,
        events: &mut Vec<CoreLiveEvent>,
    ) {
        self.track(attempt_id, progress, events, false);
    }

    fn track(
        &mut self,
        attempt_id: &str,
        progress: &ModelProgress,
        events: &mut Vec<CoreLiveEvent>,
        seed: bool,
    ) {
        if self.attempt_id.as_deref() != Some(attempt_id) {
            self.emit_end_all(events);
            self.attempt_id = Some(attempt_id.to_owned());
        }
        let generation = progress.observation().generation;
        if generation != self.generation {
            let old_gen = self.generation;
            for item_id in std::mem::take(&mut self.active_text).into_keys() {
                events.push(CoreLiveEvent::TextStreamEnded {
                    attempt_id: attempt_id.to_owned(),
                    item_id,
                    generation: old_gen,
                });
            }
            self.active_reasoning.clear();
        }
        self.generation = generation;

        let next_recovery = progress.observation().recovery.as_ref();
        if seed {
            self.last_recovery = next_recovery.cloned();
        }
        match (&self.last_recovery, next_recovery) {
            (prev, Some(status)) if prev.as_ref() != Some(status) => {
                self.last_recovery = Some(status.clone());
                events.push(CoreLiveEvent::ModelRecovery {
                    attempt_id: attempt_id.to_owned(),
                    status: status.clone(),
                });
            }
            (Some(_), None) => {
                self.last_recovery = None;
                events.push(CoreLiveEvent::ModelRecoveryCleared {
                    attempt_id: attempt_id.to_owned(),
                });
            }
            _ => {}
        }

        let mut seen_text = BTreeMap::new();
        for part in progress.parts().iter() {
            match part.identity() {
                ObservedPartIdentity::Aggregate {
                    channel: AggregateChannel::Text,
                } => {
                    seen_text.insert("aggregate:text".to_owned(), part);
                }
                ObservedPartIdentity::Aggregate {
                    channel: AggregateChannel::Reasoning,
                } => {
                    self.emit_reasoning_part(
                        attempt_id,
                        generation,
                        seed,
                        ReasoningPartTarget {
                            baseline_key: "aggregate:reasoning",
                            item_id: "aggregate:reasoning",
                            is_summary: false,
                        },
                        part,
                        events,
                    );
                }
                ObservedPartIdentity::Provider(identity) => match identity.part {
                    ObservedPartKind::OutputText => {
                        let key = format!("{}:{}", identity.item_id, identity.content_index);
                        seen_text.insert(key, part);
                    }
                    ObservedPartKind::ReasoningText | ObservedPartKind::SummaryText => {
                        let item_id = format!("{}:{}", identity.item_id, identity.content_index);
                        let (baseline_key, is_summary) = match identity.part {
                            ObservedPartKind::SummaryText => (format!("summary:{item_id}"), true),
                            ObservedPartKind::ReasoningText => (format!("raw:{item_id}"), false),
                            ObservedPartKind::OutputText => unreachable!(),
                        };
                        self.emit_reasoning_part(
                            attempt_id,
                            generation,
                            seed,
                            ReasoningPartTarget {
                                baseline_key: &baseline_key,
                                item_id: &item_id,
                                is_summary,
                            },
                            part,
                            events,
                        );
                    }
                },
            }
        }

        let ended_keys: Vec<String> = self
            .active_text
            .keys()
            .filter(|key| !seen_text.contains_key(*key))
            .cloned()
            .collect();
        for item_id in ended_keys {
            self.active_text.remove(&item_id);
            events.push(CoreLiveEvent::TextStreamEnded {
                attempt_id: attempt_id.to_owned(),
                item_id,
                generation,
            });
        }

        for (item_id, part) in seen_text {
            match self.active_text.get(&item_id) {
                None if seed => {
                    self.active_text.insert(item_id, part.baseline());
                }
                None => {
                    events.push(CoreLiveEvent::TextStreamStarted {
                        attempt_id: attempt_id.to_owned(),
                        item_id: item_id.clone(),
                        generation,
                    });
                    if !part.is_empty() {
                        events.push(CoreLiveEvent::TextStreamDelta {
                            attempt_id: attempt_id.to_owned(),
                            item_id: item_id.clone(),
                            generation,
                            text: part.text(),
                            replace: false,
                        });
                    }
                    self.active_text.insert(item_id, part.baseline());
                }
                Some(prev) => match part.increment_since(prev) {
                    ContentIncrement::Current => {}
                    ContentIncrement::Append(text) => {
                        if !text.is_empty() {
                            events.push(CoreLiveEvent::TextStreamDelta {
                                attempt_id: attempt_id.to_owned(),
                                item_id: item_id.clone(),
                                generation,
                                text,
                                replace: false,
                            });
                        }
                        self.active_text.insert(item_id, part.baseline());
                    }
                    ContentIncrement::Replace(text) => {
                        events.push(CoreLiveEvent::TextStreamDelta {
                            attempt_id: attempt_id.to_owned(),
                            item_id: item_id.clone(),
                            generation,
                            text,
                            replace: true,
                        });
                        self.active_text.insert(item_id, part.baseline());
                    }
                },
            }
        }
    }

    fn emit_reasoning_part(
        &mut self,
        attempt_id: &str,
        generation: u32,
        seed: bool,
        target: ReasoningPartTarget<'_>,
        part: &ObservedPart,
        events: &mut Vec<CoreLiveEvent>,
    ) {
        let ReasoningPartTarget {
            baseline_key,
            item_id,
            is_summary,
        } = target;
        match self.active_reasoning.get(baseline_key) {
            None => {
                if !seed && !part.is_empty() {
                    events.push(CoreLiveEvent::ReasoningDelta {
                        attempt_id: attempt_id.to_owned(),
                        item_id: item_id.to_owned(),
                        generation,
                        text: part.text(),
                        replace: false,
                        is_summary,
                    });
                }
                self.active_reasoning
                    .insert(baseline_key.to_owned(), part.baseline());
            }
            Some(prev) => match part.increment_since(prev) {
                ContentIncrement::Current => {}
                ContentIncrement::Append(text) => {
                    if !text.is_empty() {
                        events.push(CoreLiveEvent::ReasoningDelta {
                            attempt_id: attempt_id.to_owned(),
                            item_id: item_id.to_owned(),
                            generation,
                            text,
                            replace: false,
                            is_summary,
                        });
                    }
                    self.active_reasoning
                        .insert(baseline_key.to_owned(), part.baseline());
                }
                ContentIncrement::Replace(text) => {
                    events.push(CoreLiveEvent::ReasoningDelta {
                        attempt_id: attempt_id.to_owned(),
                        item_id: item_id.to_owned(),
                        generation,
                        text,
                        replace: true,
                        is_summary,
                    });
                    self.active_reasoning
                        .insert(baseline_key.to_owned(), part.baseline());
                }
            },
        }
    }
}

struct ReasoningPartTarget<'a> {
    baseline_key: &'a str,
    item_id: &'a str,
    is_summary: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ObservedItemKind, ProviderPartIdentity};

    #[test]
    fn summary_and_raw_reasoning_at_same_item_and_index_do_not_collide() {
        let mut events = Vec::new();
        let mut tracker = ModelProgressTracker::default();

        let summary_1 = ObservedPart::new(ObservedPartIdentity::Provider(ProviderPartIdentity {
            item_id: Arc::from("rs_1"),
            output_index: Some(0),
            item_kind: ObservedItemKind::Reasoning,
            part: ObservedPartKind::SummaryText,
            content_index: 0,
        }))
        .appended("**Plan**");

        let raw_1 = ObservedPart::new(ObservedPartIdentity::Provider(ProviderPartIdentity {
            item_id: Arc::from("rs_1"),
            output_index: Some(0),
            item_kind: ObservedItemKind::Reasoning,
            part: ObservedPartKind::ReasoningText,
            content_index: 0,
        }))
        .appended("Step 1");

        tracker.observe(
            "att-1",
            &ModelProgress::new(1, vec![summary_1.clone(), raw_1.clone()]),
            &mut events,
        );

        let summary_2 = summary_1.appended("\n**Execute**");
        let raw_2 = raw_1.appended(" -> Step 2");

        tracker.observe(
            "att-1",
            &ModelProgress::new(2, vec![summary_2, raw_2]),
            &mut events,
        );

        assert_eq!(events.len(), 4);
        assert!(matches!(
            &events[0],
            CoreLiveEvent::ReasoningDelta {
                item_id,
                text,
                replace: false,
                is_summary: true,
                ..
            } if item_id == "rs_1:0" && text == "**Plan**"
        ));
        assert!(matches!(
            &events[1],
            CoreLiveEvent::ReasoningDelta {
                item_id,
                text,
                replace: false,
                is_summary: false,
                ..
            } if item_id == "rs_1:0" && text == "Step 1"
        ));
        assert!(matches!(
            &events[2],
            CoreLiveEvent::ReasoningDelta {
                item_id,
                text,
                replace: false,
                is_summary: true,
                ..
            } if item_id == "rs_1:0" && text == "\n**Execute**"
        ));
        assert!(matches!(
            &events[3],
            CoreLiveEvent::ReasoningDelta {
                item_id,
                text,
                replace: false,
                is_summary: false,
                ..
            } if item_id == "rs_1:0" && text == " -> Step 2"
        ));
    }
}
