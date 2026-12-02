use pl_tool_plan::PlanHost;

use super::*;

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
    };
    let request = question("retry");
    let mut admission = InteractionAdmission {
        run: Some(run),
        prompt: Err(SessionError::Stale),
        caller: CancellationToken::new(),
    };
    let (reply, first_acceptance) = admission
        .check(&guard, &request)?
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
        .check(&guard, &request)
        .err()
        .context("a different run must qualify its own prompt")?;
    assert!(matches!(
        rejected.downcast_ref::<SessionError>(),
        Some(SessionError::Stale)
    ));
    Ok(())
}
