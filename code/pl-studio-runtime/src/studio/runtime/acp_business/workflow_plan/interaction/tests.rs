use pl_tool_plan::PlanHost;

use super::*;

#[tokio::test]
async fn studio_receipt_keeps_public_answers_for_the_original_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let modes = crate::mode::ThreadModeManager::default();
    crate::studio::thread::register_builtins(&modes)?;
    let owner = AcpWorkflowPlanOwner::load_or_init(
        "fixture-thread".into(),
        true,
        dir.path().into(),
        modes.clone(),
        None,
    )
    .await?;
    let secret = "synthetic-owner-only-answer-a901e8";
    let id = "fixture-question";
    let questions =
        [("public", false), ("secret", true)].map(|(id, is_secret)| crate::UserQuestion {
            id: id.into(),
            header: "Fixture".into(),
            question: "What should the model receive?".into(),
            is_secret,
            options: None,
        });
    let mut record = InteractionRecord::new(
        AcpPendingInteraction::Question {
            id: id.into(),
            questions: questions.to_vec(),
        },
        "fixture-thread".into(),
        "anywork_request_user_input".into(),
        "fixture-hash".into(),
    );
    record.resolution = Some(
        record.record_answers(
            &questions,
            [("public", "Visible response"), ("secret", secret)]
                .map(|(id, answer)| {
                    (
                        id.into(),
                        UserInputAnswer {
                            answers: vec![answer.into()],
                        },
                    )
                })
                .into(),
        )?,
    );
    owner
        .inner
        .lock()
        .unwrap()
        .interactions
        .push(record.clone());
    let (model, _) = owner
        .interaction_status(Some(id.into()), None, &CancellationToken::new())?
        .into_parts()?;
    assert_eq!(model["answers"]["secret"]["answers"][0], secret);

    let studio = owner
        .observed_question_receipt(id)
        .context("Studio receipt")?;
    assert_eq!(
        studio["answers"]["public"]["answers"][0],
        "Visible response"
    );
    assert_eq!(studio["redactedQuestionIds"][0], "secret");
    assert!(studio["answers"].get("secret").is_none());
    let saved = PersistedAcpPlan {
        plan: PlanRecord::default(),
        interactions: vec![record],
    };
    let bytes = serde_json::to_string(&saved)?;
    assert!(!bytes.contains(secret));
    tokio::fs::write(dir.path().join(super::super::PLAN_FILE_NAME), bytes).await?;
    let reopened = AcpWorkflowPlanOwner::load_or_init(
        "fixture-thread".into(),
        true,
        dir.path().into(),
        modes,
        None,
    )
    .await?;
    assert_eq!(reopened.observed_question_receipt(id), Some(studio));
    assert!(reopened.observed_question_receipt("foreign-id").is_none());
    Ok(())
}

async fn load_root(dir: &Path, thread_id: &str) -> Result<std::sync::Arc<AcpWorkflowPlanOwner>> {
    let modes = crate::mode::ThreadModeManager::default();
    crate::studio::thread::register_builtins(&modes)?;
    AcpWorkflowPlanOwner::load_or_init(thread_id.into(), true, dir.into(), modes, None).await
}

async fn store_receipts(
    dir: &Path,
    plan: PlanRecord,
    interactions: Vec<InteractionRecord>,
) -> Result<()> {
    let bytes = serde_json::to_vec(&PersistedAcpPlan { plan, interactions })?;
    tokio::fs::write(dir.join(super::super::PLAN_FILE_NAME), bytes).await?;
    Ok(())
}

#[tokio::test]
async fn legacy_acp_plan_keeps_document_and_revision_without_materializing_a_card() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let context = AcpPlanToolContext {
        call_id: "read-legacy-plan".into(),
        turn_id: "legacy-turn".into(),
        now_ms: 1,
    };
    let content = "# Legacy plan\n\n- Verify persisted content.";
    let (legacy, outcome) = apply_plan_transition(
        &PlanRecord::default(),
        PlanTransitionArgs {
            target_state: PlanState::AwaitingConfirmation,
            content: Some(content.into()),
            feedback: None,
            reason: None,
            force: false,
            expected_revision: Some(0),
            idempotency_key: None,
        },
        "legacy-submission".into(),
        PlanActor::Agent,
        1,
    )?;
    assert!(outcome.accepted);
    let path = dir.path().join(super::super::PLAN_FILE_NAME);
    let bytes = serde_json::to_vec(&legacy)?;
    tokio::fs::write(&path, &bytes).await?;

    let modes = crate::mode::ThreadModeManager::default();
    crate::studio::thread::register_builtins(&modes)?;
    let owner = AcpWorkflowPlanOwner::load_or_init(
        "legacy-thread".into(),
        true,
        dir.path().into(),
        modes,
        None,
    )
    .await?;
    assert_eq!(owner.current(context).await?, outcome.snapshot);
    assert!(owner.snapshot().pending_interaction.is_none());
    assert_eq!(tokio::fs::read(path).await?, bytes);
    Ok(())
}

#[tokio::test]
async fn legacy_approved_plan_preserves_its_history_when_submitting_a_new_version() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let change = |state, content, revision| PlanTransitionArgs {
        target_state: state,
        content,
        feedback: None,
        reason: None,
        force: false,
        expected_revision: Some(revision),
        idempotency_key: None,
    };
    let (old, _) = apply_plan_transition(
        &PlanRecord::default(),
        change(
            PlanState::AwaitingConfirmation,
            Some("# Old plan".into()),
            0,
        ),
        "legacy-submit".into(),
        PlanActor::Agent,
        1,
    )?;
    let (legacy, approved) = apply_plan_transition(
        &old,
        change(PlanState::Approved, None, 1),
        "legacy-approve".into(),
        PlanActor::User,
        2,
    )?;
    assert!(approved.accepted);
    let path = dir.path().join(super::super::PLAN_FILE_NAME);
    tokio::fs::write(path, serde_json::to_vec(&legacy)?).await?;
    let modes = crate::mode::ThreadModeManager::default();
    let owner = AcpWorkflowPlanOwner::load_or_init(
        "legacy-child".into(),
        false,
        dir.path().into(),
        modes,
        None,
    )
    .await?;
    let context = |id: &str| AcpPlanToolContext {
        call_id: id.into(),
        turn_id: "current-turn".into(),
        now_ms: 3,
    };
    assert_eq!(owner.current(context("read")).await?, approved.snapshot);
    let unqualified = owner
        .transition(change(PlanState::Drafting, None, 2), context("no-peer"))
        .await;
    assert!(unqualified.is_err());
    assert_eq!(
        owner.current(context("after-rejection")).await?,
        approved.snapshot
    );
    let draft = owner
        .transition_plan_fixture(change(PlanState::Drafting, None, 2), context("draft"))
        .await?;
    assert!(draft.accepted);
    let next = owner
        .transition_plan_fixture(
            change(
                PlanState::AwaitingConfirmation,
                Some("# New plan".into()),
                3,
            ),
            context("submit"),
        )
        .await?;
    assert!(next.accepted);
    let next_document = next.snapshot.document.context("new Plan document")?;
    assert_eq!(next_document.revision, 2);
    assert_eq!(next_document.content, "# New plan");
    let history = owner
        .history(
            pl_tool_plan::PlanHistoryArgs { limit: None },
            context("history"),
        )
        .await?;
    assert_eq!(&history.history[..2], &legacy.history);
    assert_eq!(history.history.len(), 4);
    Ok(())
}

#[test]
fn a_decided_question_is_replayed_only_in_its_origin_run() -> Result<()> {
    let run = RunId {
        instance: 1,
        sequence: 1,
    };
    let question = |id: &str| {
        InteractionRecord::new(
            AcpPendingInteraction::Question {
                id: id.into(),
                questions: vec![],
            },
            "thread".into(),
            "anywork_request_user_input".into(),
            "arguments".into(),
        )
    };
    let mut original = question("original");
    original.origin_run = Some(run);
    original.resolution = Some(Resolution::Cancelled {
        plan_revision: None,
    });
    let guard = AcpWorkflowStateInner {
        workflow: None,
        plan: PlanRecord::default(),
        interactions: vec![original],
        wake_claim: None,
        unconfirmed_write: None,
    };
    let request = question("retry");
    let caller = CancellationToken::new();
    let mut admission = AcpInteractionRun {
        owner: Weak::new(),
        run: Some(run),
        lifetime: Err(SessionError::Stale),
    };
    let (reply, first_acceptance) = admission
        .check(&guard, &request, &caller)?
        .context("same run must reuse the earlier decision")?
        .into_parts()?;
    assert_eq!(reply["interactionId"], "original");
    assert_eq!(reply["status"], "cancelled");
    assert!(first_acceptance.is_none());

    admission.run = Some(RunId {
        sequence: run.sequence + 1,
        ..run
    });
    // A new run reaches the normal prompt admission check. The synthetic
    // admission here has no live SDK prompt and must fail that check.
    let rejected = admission
        .check(&guard, &request, &caller)
        .err()
        .context("a different run must qualify its own prompt")?;
    assert!(matches!(
        rejected.downcast_ref::<SessionError>(),
        Some(SessionError::Stale)
    ));
    Ok(())
}

async fn owner_in_planning(dir: &Path) -> Result<Arc<AcpWorkflowPlanOwner>> {
    let owner = load_root(dir, "interaction-origin").await?;
    owner.reconcile_run_for_turn().await?;
    let workflow = owner.workflow_current_json().await?;
    let planning = owner
        .workflow_transition(
            crate::workflow_tool::machine::TransitionInput {
                expected_run_id: workflow["runId"]
                    .as_str()
                    .context("workflow run ID")?
                    .into(),
                expected_revision: workflow["revision"].as_u64().context("workflow revision")?,
                expected_state_id: "triage".into(),
                target_state_id: "planning".into(),
                force: true,
                completion: crate::workflow_tool::machine::CompletionInput {
                    reason: "prepare owner test".into(),
                    summary: "enter planning".into(),
                    evidence: Vec::new(),
                },
            },
            crate::workflow_tool::machine::WorkflowOperation {
                turn_id: "setup".into(),
                call_id: "setup".into(),
            },
            "setup".into(),
        )
        .await?;
    assert_eq!(planning["accepted"], true);
    Ok(owner)
}

fn test_run(
    owner: &AcpWorkflowPlanOwner,
    sequence: u64,
    lifetime: CancellationToken,
) -> AcpInteractionRun {
    AcpInteractionRun {
        owner: Arc::downgrade(&owner.inner),
        run: Some(RunId {
            instance: 1,
            sequence,
        }),
        lifetime: Ok(lifetime),
    }
}

#[tokio::test]
async fn stale_origin_can_replay_its_receipt_but_cannot_borrow_the_next_run() -> Result<()> {
    const ASK: &str = "anywork_request_user_input";
    const PLAN: &str = "anywork_plan_transition";
    let dir = tempfile::tempdir()?;
    let owner = owner_in_planning(dir.path()).await?;
    let caller = CancellationToken::new();
    let original_lifetime = CancellationToken::new();
    let original = test_run(&owner, 1, original_lifetime.clone());
    let next = test_run(&owner, 2, CancellationToken::new());
    let question = crate::UserQuestion {
        id: "choice".into(),
        header: "Choice".into(),
        question: "Continue?".into(),
        is_secret: false,
        options: None,
    };
    let first = owner
        .ask_user_for_run(
            "original".into(),
            vec![question.clone()],
            ASK.into(),
            "original-hash".into(),
            &caller,
            &original,
        )
        .await?
        .into_parts()?;
    assert_eq!(first.1.as_deref(), Some("original"));
    owner
        .answer_interaction("original", AcpHostInteractionAnswer::Cancel)
        .await?;
    original_lifetime.cancel();

    let replay = owner
        .ask_user_for_run(
            "retry".into(),
            vec![question.clone()],
            ASK.into(),
            "original-hash".into(),
            &caller,
            &original,
        )
        .await?
        .into_parts()?;
    assert_eq!(replay.0["interactionId"], "original");
    assert_eq!(replay.0["status"], "cancelled");
    assert!(replay.1.is_none());

    let path = dir.path().join(super::super::PLAN_FILE_NAME);
    let before = tokio::fs::read(&path).await?;
    let ask = |id: &str, origin| {
        owner.ask_user_for_run(
            id.into(),
            vec![question.clone()],
            ASK.into(),
            "fresh-hash".into(),
            &caller,
            origin,
        )
    };
    let plan = |id: &str, origin| {
        owner.transition_from_tool_for_run(
            PlanTransitionArgs {
                target_state: PlanState::AwaitingConfirmation,
                content: Some("# Current Plan".into()),
                feedback: None,
                reason: None,
                force: false,
                expected_revision: Some(0),
                idempotency_key: None,
            },
            AcpPlanToolContext {
                call_id: id.into(),
                turn_id: "prompt".into(),
                now_ms: 1,
            },
            &caller,
            AcpPlanConfirmation::Enabled(origin),
            PLAN.into(),
            "plan-hash".into(),
        )
    };
    for result in [
        ask("late-question", &original).await.map(|_| ()),
        plan("late-plan", &original).await.map(|_| ()),
    ] {
        assert!(
            result
                .expect_err("the original run has ended")
                .to_string()
                .contains("original ACP prompt")
        );
    }
    assert_eq!(owner.list_interaction_receipts().await?.len(), 1);
    assert_eq!(owner.snapshot().plan.context("current plan")?.revision, 0);
    assert_eq!(tokio::fs::read(&path).await?, before);

    let next_question = ask("next-question", &next).await?.into_parts()?;
    assert_eq!(next_question.1.as_deref(), Some("next-question"));
    assert!(
        ask("late-question", &original).await.is_err(),
        "a stale request must not return the next run's pending receipt"
    );
    owner
        .answer_interaction("next-question", AcpHostInteractionAnswer::Cancel)
        .await?;
    let next_plan = plan("next-plan", &next).await?.into_parts()?;
    assert_eq!(next_plan.1.as_deref(), Some("next-plan"));
    assert!(
        plan("late-plan", &original).await.is_err(),
        "a stale Plan must not return the next run's pending receipt"
    );
    assert!(
        matches!(owner.snapshot().pending_interaction, Some(AcpPendingInteraction::PlanConfirmation { id }) if id == "next-plan")
    );
    Ok(())
}

#[tokio::test]
async fn stale_plan_withdrawal_cannot_cancel_the_next_runs_pending_confirmation() -> Result<()> {
    const TOOL: &str = "anywork_plan_transition";
    let dir = tempfile::tempdir()?;
    let owner = owner_in_planning(dir.path()).await?;
    let caller = CancellationToken::new();
    let original_lifetime = CancellationToken::new();
    let original = test_run(&owner, 1, original_lifetime.clone());
    let next_lifetime = CancellationToken::new();
    let next = test_run(&owner, 2, next_lifetime.clone());
    let context = |id: &str| AcpPlanToolContext {
        call_id: id.into(),
        turn_id: id.into(),
        now_ms: 1,
    };
    let withdraw: PlanTransitionArgs =
        serde_json::from_value(serde_json::json!({"targetState": "drafting"}))?;
    assert!(withdraw.expected_revision.is_none());
    original_lifetime.cancel();

    let submitted = owner
        .transition_from_tool_for_run(
            serde_json::from_value(serde_json::json!({
                "targetState": "awaitingConfirmation",
                "content": "# Confirm the new run",
            }))?,
            context("next-plan"),
            &caller,
            AcpPlanConfirmation::Enabled(&next),
            TOOL.into(),
            "submission".into(),
        )
        .await?
        .into_parts()?;
    assert_eq!(submitted.1.as_deref(), Some("next-plan"));
    assert_eq!(submitted.0["submittedPlanRevision"], 1);
    let path = dir.path().join(super::super::PLAN_FILE_NAME);
    let bytes = tokio::fs::read(&path).await?;
    let mut changes = owner.subscribe_interaction_wake();
    changes.borrow_and_update();

    for confirmation in [
        AcpPlanConfirmation::Enabled(&original),
        AcpPlanConfirmation::Disabled(&original),
    ] {
        let stale = owner
            .transition_from_tool_for_run(
                withdraw.clone(),
                context("late-withdrawal"),
                &caller,
                confirmation,
                TOOL.into(),
                "withdraw".into(),
            )
            .await;
        let error = stale.err().context("stale withdrawal must fail")?;
        assert!(error.to_string().contains("original ACP prompt"));
    }
    assert_eq!(tokio::fs::read(&path).await?, bytes);
    assert_eq!(owner.snapshot().plan.context("pending Plan")?.revision, 1);
    assert_eq!(
        owner
            .interaction_status(Some("next-plan".into()), None, &caller)?
            .status(),
        InteractionStatus::Pending
    );
    assert!(!changes.has_changed()?);
    assert!(owner.claim_interaction_wake().is_none());

    // A valid later prompt can update the same Plan. The Plan bears no historical
    // run restriction and still applies its usual revision comparison.
    next_lifetime.cancel();
    let latest_lifetime = CancellationToken::new();
    let latest = test_run(&owner, 3, latest_lifetime.clone());
    let conflict = owner
        .transition_from_tool_for_run(
            PlanTransitionArgs {
                expected_revision: Some(0),
                ..withdraw.clone()
            },
            context("revision-conflict"),
            &caller,
            AcpPlanConfirmation::Enabled(&latest),
            TOOL.into(),
            "withdraw-with-old-revision".into(),
        )
        .await?
        .into_parts()?
        .0;
    assert_eq!(conflict["error"]["code"], "staleRevision");
    assert!(!changes.has_changed()?);

    let withdrawn = owner
        .transition_from_tool_for_run(
            withdraw.clone(),
            context("valid-withdrawal"),
            &caller,
            AcpPlanConfirmation::Enabled(&latest),
            TOOL.into(),
            "withdraw".into(),
        )
        .await?
        .into_parts()?
        .0;
    assert_eq!(withdrawn["accepted"], true);
    assert_eq!(withdrawn["snapshot"]["revision"], 2);
    assert_eq!(withdrawn["snapshot"]["state"], "drafting");
    assert!(changes.has_changed()?);
    assert_eq!(
        owner
            .interaction_status(Some("next-plan".into()), None, &caller)?
            .status(),
        InteractionStatus::Cancelled
    );
    assert!(owner.claim_interaction_wake().is_none());

    latest_lifetime.cancel();
    let replay = owner
        .transition_from_tool_for_run(
            withdraw,
            context("valid-withdrawal"),
            &caller,
            AcpPlanConfirmation::Enabled(&latest),
            TOOL.into(),
            "withdraw".into(),
        )
        .await?
        .into_parts()?
        .0;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["snapshot"]["revision"], 2);
    Ok(())
}

#[tokio::test]
async fn registry_recovers_original_receipts_and_keeps_secret_answers_live_only() -> Result<()> {
    const OWNER: &str = "original-thread";
    const TOOL: &str = "anywork_request_user_input";
    const SECRET: &str = "synthetic live answer";
    let dir = tempfile::tempdir()?;
    let previous = InteractionRecord::new(
        AcpPendingInteraction::Question {
            id: "previous".into(),
            questions: Vec::new(),
        },
        OWNER.into(),
        TOOL.into(),
        "previous-arguments".into(),
    );
    let mut previous = previous;
    previous.resolution = Some(Resolution::Cancelled {
        plan_revision: None,
    });
    let current = InteractionRecord::new(
        AcpPendingInteraction::Question {
            id: "original".into(),
            questions: vec![crate::UserQuestion {
                id: "secret".into(),
                header: "Token".into(),
                question: "What is the token?".into(),
                is_secret: true,
                options: None,
            }],
        },
        OWNER.into(),
        TOOL.into(),
        "original-arguments".into(),
    );
    store_receipts(dir.path(), PlanRecord::default(), vec![previous, current]).await?;
    let owner = load_root(dir.path(), OWNER).await?;
    let receipts = owner.list_interaction_receipts().await?;
    assert!(
        receipts
            .iter()
            .map(|row| (
                row.interaction_id.as_str(),
                row.tool_id.as_str(),
                row.status
            ))
            .eq([
                ("original", TOOL, InteractionStatus::Pending),
                ("previous", TOOL, InteractionStatus::Cancelled),
            ])
    );
    let id = receipts[0].interaction_id.as_str();
    let token = CancellationToken::new();
    let pending = owner
        .query_interaction_receipt(id, &token)
        .await?
        .context("original pending receipt")?;
    assert_eq!(pending.status(), InteractionStatus::Pending);
    owner
        .answer_interaction(
            id,
            AcpHostInteractionAnswer::Question {
                answers: HashMap::from([(
                    "secret".into(),
                    UserInputAnswer {
                        answers: vec![SECRET.into()],
                    },
                )]),
            },
        )
        .await?;
    let live = owner
        .query_interaction_receipt(id, &token)
        .await?
        .context("live receipt")?;
    assert_eq!(live.status(), InteractionStatus::Resolved);
    let (live, accepted) = live.into_parts()?;
    let (author_result, _) = owner.interaction_status(None, None, &token)?.into_parts()?;
    assert_eq!(author_result, live);
    assert_eq!(live["answers"]["secret"]["answers"][0], SECRET);
    assert!(live.get("redactedQuestionIds").is_none());
    assert!(accepted.is_none());
    assert_eq!(owner.claim_interaction_wake().as_deref(), Some(id));
    owner.finish_interaction_wake(id, false).await?;
    let on_disk = tokio::fs::read_to_string(dir.path().join(super::super::PLAN_FILE_NAME)).await?;
    assert!(!on_disk.contains(SECRET));
    owner.close_persistence().await?;
    assert!(owner.query_interaction_receipt(id, &token).await.is_err());
    drop(owner);

    let reopened = load_root(dir.path(), OWNER).await?;
    let receipts = reopened.list_interaction_receipts().await?;
    assert!(
        receipts
            .iter()
            .map(|row| (row.interaction_id.as_str(), row.status))
            .eq([
                ("original", InteractionStatus::Resolved),
                ("previous", InteractionStatus::Cancelled),
            ])
    );
    let (cold, _) = reopened
        .query_interaction_receipt(id, &token)
        .await?
        .context("saved receipt")?
        .into_parts()?;
    assert_eq!(cold["status"], "resolved");
    assert_eq!(cold["redactedQuestionIds"], serde_json::json!(["secret"]));
    assert_eq!(cold["answers"], serde_json::json!({}));
    assert_eq!(reopened.claim_interaction_wake().as_deref(), Some(id));

    let foreign_dir = tempfile::tempdir()?;
    let foreign = load_root(foreign_dir.path(), "other-thread").await?;
    assert!(foreign.list_interaction_receipts().await?.is_empty());
    assert_eq!(
        foreign
            .interaction_status(Some(id.into()), None, &token)?
            .status(),
        InteractionStatus::NotFound
    );
    assert!(
        foreign
            .query_interaction_receipt(id, &token)
            .await?
            .is_none()
    );
    assert!(load_root(dir.path(), "other-thread").await.is_err());
    Ok(())
}

async fn owner_with_pending_plan(
    dir: &Path,
    thread_id: &str,
    interaction_id: &str,
) -> Result<std::sync::Arc<AcpWorkflowPlanOwner>> {
    let (plan, submitted) = apply_plan_transition(
        &PlanRecord::default(),
        PlanTransitionArgs {
            target_state: PlanState::AwaitingConfirmation,
            content: Some("# Plan awaiting confirmation".into()),
            feedback: None,
            reason: None,
            force: false,
            expected_revision: Some(0),
            idempotency_key: None,
        },
        interaction_id.into(),
        PlanActor::Agent,
        1,
    )?;
    assert!(submitted.accepted);
    let mut pending = InteractionRecord::new(
        AcpPendingInteraction::PlanConfirmation {
            id: interaction_id.into(),
        },
        thread_id.into(),
        "anywork_plan_transition".into(),
        "plan-arguments".into(),
    );
    pending.plan_version = Some(PlanVersion {
        revision: plan.revision,
        document_hash: plan
            .document
            .as_ref()
            .context("submitted document")?
            .hash
            .clone(),
    });
    store_receipts(dir, plan, vec![pending]).await?;
    load_root(dir, thread_id).await
}

#[tokio::test]
async fn agent_withdrawal_notifies_interaction_waiters_without_requesting_a_reminder() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let id = "withdrawal";
    let owner = owner_with_pending_plan(dir.path(), "withdrawal-thread", id).await?;
    let token = CancellationToken::new();
    let mut changes = owner.subscribe_interaction_wake();
    changes.borrow_and_update();
    assert_eq!(
        owner
            .interaction_status(Some(id.into()), None, &token)?
            .status(),
        InteractionStatus::Pending
    );

    let withdrawn = owner
        .transition_agent_plan_for_run(
            PlanTransitionArgs {
                target_state: PlanState::Drafting,
                content: None,
                feedback: None,
                reason: None,
                force: false,
                expected_revision: Some(1),
                idempotency_key: None,
            },
            AcpPlanToolContext {
                call_id: "withdraw".into(),
                turn_id: "turn".into(),
                now_ms: 2,
            },
            test_run(&owner, 1, CancellationToken::new()),
            token.clone(),
        )
        .await?;
    assert!(withdrawn.accepted);
    tokio::time::timeout(std::time::Duration::from_secs(5), changes.changed()).await??;
    let (receipt, _) = owner
        .interaction_status(Some(id.into()), None, &token)?
        .into_parts()?;
    assert_eq!(receipt["status"], "cancelled");
    assert_eq!(receipt["decision"], "cancelled");
    assert_eq!(receipt["planRevision"], 2);
    assert_eq!(
        owner
            .query_interaction_receipt(id, &token)
            .await?
            .context("withdrawn receipt")?
            .status(),
        InteractionStatus::Cancelled
    );
    assert_eq!(
        owner.list_interaction_receipts().await?[0].status,
        InteractionStatus::Cancelled
    );
    assert!(owner.snapshot().pending_interaction.is_none());
    assert!(owner.claim_interaction_wake().is_none());
    Ok(())
}

#[tokio::test]
async fn installed_plan_approval_survives_sync_failure_and_conflicting_decision() -> Result<()> {
    const OWNER: &str = "approval-thread";
    const ID: &str = "approval";
    let dir = tempfile::tempdir()?;
    let owner = owner_with_pending_plan(dir.path(), OWNER, ID).await?;
    let path = dir.path().join(super::super::PLAN_FILE_NAME);
    let backup = path.with_extension("before.json");
    tokio::fs::rename(&path, &backup).await?;
    tokio::fs::create_dir(&path).await?;
    let blocked = owner
        .answer_interaction(ID, AcpHostInteractionAnswer::ApprovePlan)
        .await;
    tokio::fs::remove_dir(&path).await?;
    tokio::fs::rename(&backup, &path).await?;
    assert!(blocked.is_err());
    assert_eq!(
        owner.list_interaction_receipts().await?[0].status,
        InteractionStatus::Pending
    );

    let mut changes = owner.subscribe_interaction_wake();
    changes.borrow_and_update();
    owner.set_persistence_confirmation_blocked_for_test(true);
    owner.fail_next_install_confirmation();
    let error = owner
        .answer_interaction(ID, AcpHostInteractionAnswer::ApprovePlan)
        .await
        .expect_err("post-replacement failure must reach the caller");
    assert!(format!("{error:#}").contains("injected failure after replacing ACP state"));
    let installed = tokio::fs::read(&path).await?;
    let disk: serde_json::Value = serde_json::from_slice(&installed)?;
    assert_eq!(disk["state"], "approved");
    assert_eq!(disk["revision"], 2);
    // Recovery can start from the owner signal without a tool query or another decision.
    tokio::time::timeout(std::time::Duration::from_secs(5), changes.changed()).await??;
    assert!(owner.snapshot().pending_interaction.is_some());
    assert!(owner.claim_interaction_wake().is_none());
    let failed_repair = owner.repair_persistence().await;
    assert!(failed_repair.is_err());
    assert!(!changes.has_changed()?);
    assert!(owner.claim_interaction_wake().is_none());
    owner.set_persistence_confirmation_blocked_for_test(false);
    owner.repair_persistence().await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), changes.changed()).await??;
    assert_eq!(owner.claim_interaction_wake().as_deref(), Some(ID));
    owner.finish_interaction_wake(ID, false).await?;
    let token = CancellationToken::new();
    let (approval, _) = owner
        .interaction_status(Some(ID.into()), None, &token)?
        .into_parts()?;
    assert_eq!(approval["decision"], "approved");
    assert_eq!(approval["planRevision"], 2);
    assert_eq!(
        owner.list_interaction_receipts().await?[0].status,
        InteractionStatus::Resolved
    );
    let late = owner
        .answer_interaction(
            ID,
            AcpHostInteractionAnswer::RevisePlan {
                feedback: "late conflict".into(),
            },
        )
        .await;
    assert!(late.is_err());
    assert_eq!(tokio::fs::read(&path).await?, installed);
    owner.close_persistence().await?;
    drop(owner);

    let reopened = load_root(dir.path(), OWNER).await?;
    let (restored, _) = reopened
        .query_interaction_receipt(ID, &token)
        .await?
        .context("restored approval")?
        .into_parts()?;
    assert_eq!(restored, approval);
    assert_eq!(reopened.claim_interaction_wake().as_deref(), Some(ID));
    Ok(())
}
