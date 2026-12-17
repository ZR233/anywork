//! Reliable member facts on the original call's owner and cold-admission path.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::{
        AggregateChannel, DynModelSession, ModelError, ModelFailureKind, ModelMemberError,
        ModelMemberSender, ModelRequest, ModelSession, ModelStepOutput, ObservedItemKind,
        ObservedPartIdentity, ObservedPartKind, PreparedModelCall, ProviderPartIdentity,
    },
    thread::{
        AttemptOutcome, AttemptStatus, HistoryExport, ModelStepLimit, TurnInput,
        history_sink::ThreadPersistenceLink,
    },
};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct Store {
    writes: Mutex<Vec<Arc<HistoryExport>>>,
}

impl Store {
    fn attach() -> (Arc<Self>, ThreadPersistenceLink) {
        let (link, mut commits, _signal) = ThreadPersistenceLink::channel();
        let store = Arc::new(Self::default());
        let worker = Arc::clone(&store);
        tokio::spawn(async move {
            while let Some(write) = commits.recv().await {
                worker.writes.lock().unwrap().push(write);
            }
        });
        (store, link)
    }

    async fn wait_sequence(&self, sequence: u64) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self
                    .writes
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|w| w.effect.sequence >= sequence)
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("persistence receiver did not observe committed sequence");
    }
}

#[derive(Clone, Copy)]
enum Ending {
    Complete,
    ShortMembers,
    DuplicateAllocation,
    Cancel,
    Closing,
    Conflict,
    Fail,
    Queued,
    InvalidGeneration,
}

struct MemberModel {
    admitted: Arc<Notify>,
    release: Arc<Notify>,
    held_sender: Arc<Mutex<Option<ModelMemberSender>>>,
    ending: Ending,
    body: String,
}

impl ModelSession for MemberModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let admitted = self.admitted.clone();
        let release = self.release.clone();
        let held_sender = self.held_sender.clone();
        let ending = self.ending;
        let payload = OpaquePayload::text(self.body.clone());
        let duplicate = matches!(ending, Ending::DuplicateAllocation)
            .then(|| OpaquePayload::text(self.body.clone()));
        Ok(PreparedModelCall::new(async move {
            let sender = request.members.as_ref().unwrap();
            *held_sender.lock().unwrap() = Some(sender.clone());
            if matches!(ending, Ending::ShortMembers) {
                for index in 0..128 {
                    let id = format!("short-{index}");
                    for _ in 0..2 {
                        sender
                            .submit(0, id.clone(), payload.clone(), None)
                            .await
                            .map_err(model_error)?;
                    }
                }
            } else if matches!(ending, Ending::Queued) {
                // Exercise owner draining even if execute becomes ready in the same poll as send.
                use futures::FutureExt;
                assert!(
                    sender
                        .submit(0, "item".into(), payload, None)
                        .now_or_never()
                        .is_none()
                );
            } else {
                sender
                    .submit(
                        u32::from(matches!(ending, Ending::InvalidGeneration)),
                        "item".into(),
                        payload.clone(),
                        None,
                    )
                    .await
                    .map_err(model_error)?;
                sender
                    .submit(0, "item".into(), payload, None)
                    .await
                    .map_err(model_error)?;
                if let Some(duplicate) = duplicate {
                    sender
                        .submit(0, "item".into(), duplicate, None)
                        .await
                        .map_err(model_error)?;
                }
            }
            admitted.notify_one();
            if matches!(ending, Ending::Cancel | Ending::Closing) {
                request.cancellation.cancelled().await;
            } else if !matches!(ending, Ending::Queued) {
                release.notified().await;
            }
            if matches!(ending, Ending::Conflict) {
                assert!(matches!(
                    sender
                        .submit(0, "item".into(), OpaquePayload::text("changed"), None)
                        .await,
                    Err(ModelMemberError::Rejected(_))
                ));
            }
            if matches!(ending, Ending::Fail) {
                return Err(model_error(std::io::Error::other(
                    "provider failed after member",
                )));
            }
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![ContextContent::Text {
                    text: Arc::from("final answer"),
                }],
                tool_calls: vec![],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn model_error(source: impl std::error::Error + Send + Sync + 'static) -> ModelError {
    ModelError {
        context_recovery: None,
        kind: ModelFailureKind::InvalidResponse,
        source: Some(Box::new(source)),
        details: None,
        usage: Box::default(),
    }
}

struct StartingModel {
    admitted: Arc<Notify>,
    complete: bool,
    queued: bool,
    conflict: bool,
    content: bool,
    identity: ObservedPartIdentity,
}

impl ModelSession for StartingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let admitted = self.admitted.clone();
        let complete = self.complete;
        let queued = self.queued;
        let conflict = self.conflict;
        let content = self.content;
        let identity = self.identity.clone();
        Ok(PreparedModelCall::new(async move {
            let sender = request.members.as_ref().unwrap();
            if queued {
                use futures::FutureExt;
                assert!(sender.start(0, identity, None).now_or_never().is_none());
                return Err(model_error(std::io::Error::other(
                    "return with occupied slot",
                )));
            }
            sender
                .start(0, identity.clone(), None)
                .await
                .map_err(model_error)?;
            let mut enriched = identity;
            if let ObservedPartIdentity::Provider(part) = &mut enriched {
                part.output_index = Some(7);
            }
            sender
                .start(0, enriched.clone(), None)
                .await
                .map_err(model_error)?;
            if conflict {
                if let ObservedPartIdentity::Provider(part) = &mut enriched {
                    part.output_index = Some(8);
                }
                return sender
                    .start(0, enriched, None)
                    .await
                    .map(|()| unreachable!("conflicting start cannot be admitted"))
                    .map_err(model_error);
            }
            if content {
                sender
                    .content_available(0, enriched.clone(), None)
                    .await
                    .map_err(model_error)?;
                sender
                    .content_available(0, enriched, None)
                    .await
                    .map_err(model_error)?;
            }
            if complete {
                sender
                    .submit(
                        0,
                        "starting-item".into(),
                        OpaquePayload::text("ended"),
                        None,
                    )
                    .await
                    .map_err(model_error)?;
            }
            admitted.notify_one();
            request.cancellation.cancelled().await;
            Err(model_error(std::io::Error::other("cancelled after start")))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn starting_identity() -> ObservedPartIdentity {
    ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from("starting-item"),
        output_index: None,
        item_kind: ObservedItemKind::Reasoning,
        part: ObservedPartKind::ReasoningText,
        content_index: 0,
    })
}

async fn exercise_start(complete: bool, content: bool) {
    let admitted = Arc::new(Notify::new());
    let (store, link) = Store::attach();
    let thread = crate::support::start(
        "starts".into(),
        DynModelSession::new(StartingModel {
            admitted: admitted.clone(),
            complete,
            queued: false,
            conflict: false,
            content,
            identity: starting_identity(),
        }),
    )
    .await
    .unwrap();
    thread.attach_history(link).await.unwrap();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let task = {
        let thread = thread.clone();
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "member-turn".into(),
                    attempt_prefix: "member-attempt".into(),
                    content: vec![],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation,
                })
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), admitted.notified())
        .await
        .unwrap();
    let effects = thread.effects().await.unwrap();
    let starts: Vec<_> = effects
        .iter()
        .filter(|e| !e.model_member_starts.is_empty())
        .collect();
    assert_eq!(
        starts.len(),
        1,
        "late output index is not a second identity"
    );
    assert_eq!(
        starts[0].model_member_starts[0].identity,
        starting_identity()
    );
    assert!(starts[0].context.is_none());
    assert!(starts[0].attempt.is_none());
    assert!(starts[0].turn.is_none());
    let snapshot = thread.snapshot();
    assert_eq!(
        snapshot.attempts.last().unwrap().status,
        AttemptStatus::Running
    );
    assert!(snapshot.attempts.last().unwrap().usage.is_none());
    assert!(
        !snapshot
            .context
            .records
            .iter()
            .any(|r| r.source == ContextSource::Assistant)
    );
    let completed: Vec<_> = effects
        .iter()
        .filter(|e| !e.model_members.is_empty())
        .collect();
    assert_eq!(completed.len(), usize::from(complete));
    let available: Vec<_> = effects
        .iter()
        .filter(|effect| !effect.model_member_content_available.is_empty())
        .collect();
    assert_eq!(available.len(), usize::from(content));
    if content {
        let effect = available[0];
        assert_eq!(effect.model_member_content_available.len(), 1);
        let member = &effect.model_member_content_available[0];
        assert_eq!(member.turn_id, "member-turn");
        assert!(!member.attempt_id.is_empty());
        assert_eq!(member.generation, 0);
        assert!(starts[0].sequence < effect.sequence);
        assert!(effect.context.is_none() && effect.attempt.is_none() && effect.turn.is_none());
        assert!(effect.model_members.is_empty());
        let restored =
            any_agent::thread::ThreadEffectBatch::decode(&effect.encode().unwrap()).unwrap();
        assert_eq!(
            restored.model_member_content_available,
            effect.model_member_content_available
        );
        if complete {
            assert!(effect.sequence < completed[0].sequence);
        }
    }
    if complete {
        assert!(starts[0].sequence < completed[0].sequence);
    }
    cancellation.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    store.wait_sequence(thread.snapshot().commit_sequence).await;
    {
        let writes = store.writes.lock().unwrap();
        assert_eq!(
            writes
                .iter()
                .map(|w| w.effect.model_member_starts.len())
                .sum::<usize>(),
            1
        );
        assert_eq!(
            writes
                .iter()
                .map(|w| w.effect.model_members.len())
                .sum::<usize>(),
            usize::from(complete)
        );
        assert_eq!(
            writes
                .iter()
                .map(|write| write.effect.model_member_content_available.len())
                .sum::<usize>(),
            usize::from(content),
            "storage stream preserves the original content evidence"
        );
        if content {
            let persisted = writes
                .iter()
                .find(|write| !write.effect.model_member_content_available.is_empty())
                .unwrap();
            assert_eq!(persisted.effect.sequence, available[0].sequence);
            assert_eq!(
                persisted.effect.encode().unwrap(),
                available[0].encode().unwrap(),
                "persisted effect preserves the exact frozen effect"
            );
        }
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn beginning_only_is_reliable_without_context_and_cancellation_drains_started_and_completed()
{
    exercise_start(false, false).await;
    exercise_start(true, false).await;
}

#[tokio::test]
async fn content_available_is_once_reliable_ordered_and_replayed_through_cancellation() {
    exercise_start(false, true).await;
    exercise_start(true, true).await;
}

#[derive(Clone, Copy, Debug)]
enum ContentEnding {
    Queued,
    MissingStart,
    WrongGeneration,
    Conflict,
    Failure,
}

struct ContentModel {
    ending: ContentEnding,
}

impl ModelSession for ContentModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let ending = self.ending;
        Ok(PreparedModelCall::new(async move {
            let sender = request.members.as_ref().unwrap();
            let mut identity = starting_identity();
            if !matches!(ending, ContentEnding::MissingStart) {
                sender
                    .start(0, identity.clone(), None)
                    .await
                    .map_err(model_error)?;
            }
            if matches!(ending, ContentEnding::Queued) {
                use futures::FutureExt;
                assert!(
                    sender
                        .content_available(0, identity, None)
                        .now_or_never()
                        .is_none()
                );
            } else {
                let generation = u32::from(matches!(ending, ContentEnding::WrongGeneration));
                sender
                    .content_available(generation, identity.clone(), None)
                    .await
                    .map_err(model_error)?;
                if matches!(ending, ContentEnding::Conflict) {
                    if let ObservedPartIdentity::Provider(part) = &mut identity {
                        part.output_index = Some(4);
                    }
                    sender
                        .content_available(0, identity.clone(), None)
                        .await
                        .map_err(model_error)?;
                    if let ObservedPartIdentity::Provider(part) = &mut identity {
                        part.output_index = Some(5);
                    }
                    sender
                        .content_available(0, identity, None)
                        .await
                        .map_err(model_error)?;
                    panic!("contradictory content identity must be rejected");
                }
            }
            Err(model_error(std::io::Error::other(
                "controlled model failure",
            )))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn content_available_checks_start_identity_generation_and_drains_queued_fact() {
    for ending in [
        ContentEnding::Queued,
        ContentEnding::MissingStart,
        ContentEnding::WrongGeneration,
        ContentEnding::Conflict,
        ContentEnding::Failure,
    ] {
        let (_store, link) = Store::attach();
        let thread = crate::support::start(
            "content-evidence".into(),
            DynModelSession::new(ContentModel { ending }),
        )
        .await
        .unwrap();
        thread.attach_history(link).await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            thread.run_turn(TurnInput {
                turn_id: "member-turn".into(),
                attempt_prefix: "member-attempt".into(),
                content: vec![],
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                cancellation: Default::default(),
            }),
        )
        .await
        .unwrap();
        assert!(result.is_err(), "{ending:?}: {result:?}");
        let effects = thread.effects().await.unwrap();
        assert_eq!(
            effects
                .iter()
                .map(|e| e.model_member_starts.len())
                .sum::<usize>(),
            usize::from(!matches!(ending, ContentEnding::MissingStart)),
            "{ending:?}",
        );
        assert_eq!(
            effects
                .iter()
                .map(|e| e.model_member_content_available.len())
                .sum::<usize>(),
            usize::from(matches!(
                ending,
                ContentEnding::Queued | ContentEnding::Conflict | ContentEnding::Failure
            )),
            "{ending:?}",
        );
        assert!(effects.iter().all(|e| e.model_members.is_empty()));
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn queued_start_drains_and_conflicts_do_not_publish_new_starts() {
    for (queued, conflict) in [(true, false), (false, true)] {
        let (_store, link) = Store::attach();
        let thread = crate::support::start(
            "starts".into(),
            DynModelSession::new(StartingModel {
                admitted: Arc::new(Notify::new()),
                complete: false,
                queued,
                conflict,
                content: false,
                identity: starting_identity(),
            }),
        )
        .await
        .unwrap();
        thread.attach_history(link).await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            thread.run_turn(TurnInput {
                turn_id: "member-turn".into(),
                attempt_prefix: "member-attempt".into(),
                content: vec![],
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                cancellation: Default::default(),
            }),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        let effects = thread.effects().await.unwrap();
        assert_eq!(
            effects
                .iter()
                .map(|e| e.model_member_starts.len())
                .sum::<usize>(),
            1
        );
        assert!(effects.iter().all(|e| e.model_members.is_empty()));
        thread.close().await.unwrap();
    }
}

#[test]
fn older_effect_does_not_infer_starts_from_completed_members() {
    let mut effect = serde_json::to_value(any_agent::thread::ThreadEffectBatch {
        model_members: vec![any_agent::model::ModelCompletedMember {
            turn_id: "turn".into(),
            attempt_id: "attempt".into(),
            generation: 0,
            member_id: "completed".into(),
            payload: OpaquePayload::text("already ended"),
        }]
        .into(),
        ..Default::default()
    })
    .unwrap();
    effect.as_object_mut().unwrap().remove("modelMemberStarts");
    effect
        .as_object_mut()
        .unwrap()
        .remove("modelMemberContentAvailable");
    let decoded: any_agent::thread::ThreadEffectBatch = serde_json::from_value(effect).unwrap();
    assert!(decoded.model_member_starts.is_empty());
    assert!(decoded.model_member_content_available.is_empty());
    assert_eq!(decoded.model_members.len(), 1);
    let aggregate = ObservedPartIdentity::Aggregate {
        channel: AggregateChannel::Text,
    };
    let started = any_agent::model::ModelStartedMember {
        turn_id: "turn".into(),
        attempt_id: "attempt".into(),
        generation: 0,
        identity: aggregate,
    };
    assert_eq!(
        serde_json::to_value(&started).unwrap()["attemptId"],
        "attempt"
    );
    let mut legacy = serde_json::to_value(any_agent::thread::ThreadEffectBatch {
        model_member_starts: vec![started].into(),
        ..Default::default()
    })
    .unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("modelMemberContentAvailable");
    let decoded: any_agent::thread::ThreadEffectBatch = serde_json::from_value(legacy).unwrap();
    assert_eq!(decoded.model_member_starts.len(), 1);
    assert!(decoded.model_member_content_available.is_empty());
}

async fn exercise(ending: Ending) {
    let admitted = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let held_sender = Arc::new(Mutex::new(None));
    let (store, link) = Store::attach();
    let model = MemberModel {
        admitted: admitted.clone(),
        release: release.clone(),
        held_sender: held_sender.clone(),
        ending,
        body: "authoritative member".into(),
    };
    let thread = crate::support::start("members".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread.attach_history(link).await.unwrap();
    let input = TurnInput {
        turn_id: "member-turn".into(),
        attempt_prefix: "member-attempt".into(),
        content: vec![ContextContent::Text {
            text: Arc::from("question"),
        }],
        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
        cancellation: Default::default(),
    };
    let cancellation = input.cancellation.clone();
    let task = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(input).await })
    };
    tokio::time::timeout(Duration::from_secs(5), admitted.notified())
        .await
        .unwrap();
    if !matches!(ending, Ending::Queued) {
        store.wait_sequence(thread.snapshot().commit_sequence).await;
        let writes = store.writes.lock().unwrap();
        let members: Vec<_> = writes
            .iter()
            .filter(|write| !write.effect.model_members.is_empty())
            .collect();
        assert_eq!(members.len(), 1, "duplicate is idempotent");
        let fact = members[0];
        assert!(fact.effect.context.is_none());
        assert!(fact.effect.attempt.is_none());
        assert!(fact.effect.turn.is_none());
        assert_eq!(
            fact.effect.model_members[0].payload.content(),
            "authoritative member"
        );
        assert_eq!(fact.effect.model_members[0].turn_id, "member-turn");
        let snapshot = thread.snapshot();
        assert_eq!(
            snapshot.attempts.last().unwrap().status,
            AttemptStatus::Running
        );
        assert!(snapshot.attempts.last().unwrap().usage.is_none());
        assert!(
            !snapshot
                .context
                .records
                .iter()
                .any(|r| r.source == ContextSource::Assistant)
        );
    }
    let closing = if matches!(ending, Ending::Closing) {
        let thread = thread.clone();
        Some(tokio::spawn(async move { thread.close().await }))
    } else {
        if matches!(ending, Ending::Cancel) {
            cancellation.cancel();
        } else {
            release.notify_one();
        }
        None
    };
    let result = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    if matches!(
        ending,
        Ending::Complete | Ending::DuplicateAllocation | Ending::Queued
    ) {
        assert!(result.is_ok(), "{result:?}");
    }
    store.wait_sequence(thread.snapshot().commit_sequence).await;
    {
        let writes = store.writes.lock().unwrap();
        let member = writes
            .iter()
            .find(|write| !write.effect.model_members.is_empty())
            .unwrap();
        assert_eq!(
            writes
                .iter()
                .map(|w| w.effect.model_members.len())
                .sum::<usize>(),
            1
        );
        let terminal = writes
            .iter()
            .find(|w| {
                w.effect
                    .attempt
                    .as_ref()
                    .is_some_and(|a| !matches!(a.outcome, AttemptOutcome::Running))
            })
            .unwrap();
        assert!(member.effect.sequence < terminal.effect.sequence);
    }
    let sender = held_sender.lock().unwrap().take().unwrap();
    assert!(
        matches!(
            sender
                .submit(0, "late".into(), OpaquePayload::text("late"), None)
                .await,
            Err(ModelMemberError::Closed)
        ),
        "unused clone cannot keep ingress alive"
    );
    if let Some(closing) = closing {
        tokio::time::timeout(Duration::from_secs(5), closing)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    } else {
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn member_effect_precedes_execute_barrier_and_terminal_without_flushing() {
    exercise(Ending::Complete).await;
}

#[tokio::test]
async fn identical_member_from_a_distinct_allocation_is_charged_without_republication() {
    exercise(Ending::DuplicateAllocation).await;
}

#[tokio::test]
async fn cancel_failure_and_conflict_preserve_previously_admitted_member() {
    for ending in [
        Ending::Cancel,
        Ending::Closing,
        Ending::Fail,
        Ending::Conflict,
    ] {
        exercise(ending).await;
    }
}

#[tokio::test]
async fn ready_execute_drains_the_slot_without_waiting_for_sender_eof() {
    exercise(Ending::Queued).await;
}

#[tokio::test]
async fn short_members_are_published_once_through_unidirectional_channel() {
    let admitted = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (store, link) = Store::attach();
    let model = MemberModel {
        admitted: admitted.clone(),
        release: release.clone(),
        held_sender: Default::default(),
        ending: Ending::ShortMembers,
        body: "pending member".into(),
    };
    let thread = crate::support::start("members".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread.attach_history(link).await.unwrap();
    let task = {
        let thread = thread.clone();
        tokio::spawn(async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "member-turn".into(),
                    attempt_prefix: "member-attempt".into(),
                    content: vec![],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: Default::default(),
                })
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), admitted.notified())
        .await
        .unwrap();
    let expected: Vec<_> = (0..128).map(|index| format!("short-{index}")).collect();
    assert_eq!(
        thread
            .effects()
            .await
            .unwrap()
            .iter()
            .map(|e| e.model_members.len())
            .sum::<usize>(),
        128
    );
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    store.wait_sequence(thread.snapshot().commit_sequence).await;
    let published: Vec<_> = store
        .writes
        .lock()
        .unwrap()
        .iter()
        .flat_map(|write| write.effect.model_members.iter())
        .map(|member| member.member_id.clone())
        .collect();
    assert_eq!(published, expected);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn wrong_generation_is_rejected_before_effect_publication() {
    let (store, link) = Store::attach();
    let model = MemberModel {
        admitted: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        held_sender: Default::default(),
        ending: Ending::InvalidGeneration,
        body: "invalid generation".into(),
    };
    let thread = crate::support::start("members".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread.attach_history(link).await.unwrap();
    let result = thread
        .run_turn(TurnInput {
            turn_id: "member-turn".into(),
            attempt_prefix: "member-attempt".into(),
            content: vec![],
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation: Default::default(),
        })
        .await;
    assert!(result.is_err());
    store.wait_sequence(thread.snapshot().commit_sequence).await;
    assert!(
        store
            .writes
            .lock()
            .unwrap()
            .iter()
            .all(|w| w.effect.model_members.is_empty())
    );
    thread.close().await.unwrap();
}
