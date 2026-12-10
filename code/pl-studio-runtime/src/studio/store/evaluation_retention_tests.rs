use super::*;
use crate::{
    AgentEvaluation, AgentEvaluationInput, AgentEvaluationOutcome, AgentEvaluationWrite,
    AgentTaskCategory, DelegationMode, DelegationPreference, EvaluateAgentRequest,
    NewThreadModelRoute,
    studio::{evaluation_identity::EvaluationGroup, paths::StudioPaths, store::StudioStore},
};
use pl_model::{config::AccountConfig, model::ModelDefinition};

fn evaluation(
    child: &str,
    account: &str,
    turn: &str,
    expected_revision: u64,
    updated_at: i64,
) -> (EvaluateAgentRequest, AgentEvaluation) {
    let input = AgentEvaluationInput {
        expected_turn_id: turn.into(),
        expected_revision,
        task_category: AgentTaskCategory::Coding,
        outcome: AgentEvaluationOutcome::Passed,
        quality: Some(4),
        instruction_following: Some(5),
        comment: format!("review for {turn}"),
    };
    let candidate = AgentEvaluation {
        agent_id: child.into(),
        parent_agent_id: "parent".into(),
        model: NewThreadModelRoute {
            account_id: account.into(),
            model_id: "same-model".into(),
            effort: None,
        },
        profile_id: "executor".into(),
        mode: DelegationMode::Profile,
        preference: DelegationPreference::Balanced,
        turn_id: turn.into(),
        revision: 0,
        task_category: input.task_category,
        outcome: input.outcome,
        quality: input.quality,
        instruction_following: input.instruction_following,
        comment: input.comment.clone(),
        created_at: updated_at,
        updated_at,
    };
    (
        EvaluateAgentRequest {
            target: child.into(),
            evaluation: input,
        },
        candidate,
    )
}

#[tokio::test]
async fn product_queries_share_confirmed_supplier_model_across_accounts_only() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = StudioPaths::from_home(temp.path().to_owned());
    let store = StudioStore::prepare_database(&paths.database()).await?;
    let templates = pl_model::config::builtin_account_catalog()?;
    let account = |id| -> AccountConfig {
        templates
            .templates
            .iter()
            .find(|template| template.id.as_str() == id)
            .expect("known deployment")
            .account
            .clone()
    };
    let model = ModelDefinition::compatible("same-model");
    let group = |account: &AccountConfig| {
        EvaluationGroup::for_binding(account, &model).map(|group| group.expect("valid service"))
    };

    // Two templates operated by one declared supplier share even across distinct service URLs.
    let paygo = group(&account("zhipu"))?;
    let coding = group(&account("zhipu-coding-plan"))?;
    let other = group(&account("openai"))?;
    let mut moved = account("zhipu");
    moved.base_url = "HTTPS://user:password@edge.example:443/v1/?api_key=private#fragment".into();
    let custom = group(&moved)?;
    moved.base_url = "https://edge.example/v1".into();
    assert_eq!(custom, group(&moved)?);
    moved.base_url = "https://edge.example/another-service".into();
    assert_ne!(custom, group(&moved)?);
    for forbidden in ["user", "password", "edge.example", "private", "fragment"] {
        assert!(!custom.encode()?.content().contains(forbidden));
    }

    for (child, source, group) in [
        ("original", "changed-or-deleted-account", &paygo),
        ("shared", "separate-account", &coding),
        ("other-supplier", "other-supplier-account", &other),
        ("recreated", "changed-or-deleted-account", &custom),
    ] {
        let (request, candidate) = evaluation(child, source, "turn", 0, 100);
        store
            .write_agent_evaluation(&request, candidate, group)
            .await?;
    }
    let shared = store
        .agent_evaluation_page(&coding, std::num::NonZeroU32::MIN)
        .await?
        .evaluations;
    assert_eq!(
        shared
            .iter()
            .map(|row| (row.agent_id.as_str(), row.model.account_id.as_str()))
            .collect::<Vec<_>>(),
        [
            ("shared", "separate-account"),
            ("original", "changed-or-deleted-account")
        ]
    );
    assert_eq!(
        store
            .agent_evaluation_page(&other, std::num::NonZeroU32::MIN)
            .await?
            .evaluations[0]
            .agent_id,
        "other-supplier"
    );
    let isolated = store
        .agent_evaluation_page(&custom, std::num::NonZeroU32::MIN)
        .await?
        .evaluations;
    assert_eq!(isolated.len(), 1);
    assert_eq!(isolated[0].agent_id, "recreated");
    store.close().await
}

async fn counts(db: &DatabaseConnection) -> Result<Vec<(String, String, i64, String)>> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "SELECT evaluation_scope,evaluation_model_id,count(*),min(agent_id) FROM agent_evaluations
         GROUP BY evaluation_scope,evaluation_model_id ORDER BY 1,2",
    ))
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get_by_index(0)?,
            row.try_get_by_index(1)?,
            row.try_get_by_index(2)?,
            row.try_get_by_index(3)?,
        ))
    })
    .collect()
}

async fn last_run(db: &DatabaseConnection) -> Result<(bool, Option<i64>)> {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT pending,last_run_at_ms FROM agent_evaluation_retention WHERE singleton=1",
        ))
        .await?
        .context("missing retention state")?;
    Ok((row.try_get_by_index(0)?, row.try_get_by_index(1)?))
}

async fn wait_for_scan(db: &DatabaseConnection) -> Result<i64> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let (false, Some(timestamp)) = last_run(db).await? {
                return Ok(timestamp);
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

#[tokio::test]
async fn retention_keeps_each_latest_thousand_and_resumes_the_last_pending_batch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = StudioPaths::from_home(temp.path().to_owned()).database();
    let store = StudioStore::prepare_database(&path).await?;
    let group = EvaluationGroup {
        scope: "supplier:a".into(),
        model_id: "same-model".into(),
    };
    let (original, candidate) = evaluation("a-0000", "source-0", "first", 0, 10);
    store
        .write_agent_evaluation(&original, candidate.clone(), &group)
        .await?;
    // Bulk fixtures take one real SQLite statement, with tie ordering for both suppliers
    // and an additional model for the first supplier to discriminate the partition key.
    store.db.execute_unprepared(
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n < 1001),
         seeds(prefix,model_id,max_n) AS (VALUES ('a','same-model',1000),
           ('b','same-model',1001),('a','another-model',1))
         INSERT INTO agent_evaluations (
           agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,
           revision,task_category,outcome,comment,created_at,updated_at,evaluation_scope,evaluation_model_id
         )
         SELECT CASE WHEN model_id='another-model' THEN 'c-0001' ELSE printf('%s-%04d',prefix,n) END,
           'parent','source-'||n,model_id,'executor','profile','balanced','first',1,
           'coding','notRated','fixture',10,10,'supplier:'||prefix,model_id
         FROM seq JOIN seeds WHERE n <= max_n",
    ).await?;

    let first_at = 1_000_000;
    store
        .evaluation_retention
        .start_with_clock(&store.db, move || ClockSample {
            wall_ms: first_at,
            monotonic: Instant::now(),
        })
        .await;
    assert_eq!(wait_for_scan(&store.db).await?, first_at);
    assert_eq!(
        counts(&store.db).await?,
        [
            (
                "supplier:a".into(),
                "another-model".into(),
                1,
                "c-0001".into()
            ),
            (
                "supplier:a".into(),
                "same-model".into(),
                1000,
                "a-0001".into()
            ),
            (
                "supplier:b".into(),
                "same-model".into(),
                1000,
                "b-0002".into()
            ),
        ]
    );
    let recent = store
        .agent_evaluation_page(&group, std::num::NonZeroU32::MIN)
        .await?
        .evaluations;
    assert_eq!(recent.len(), 10);
    assert_eq!(recent[0].agent_id, "a-1000");
    assert_eq!(recent[9].agent_id, "a-0991");

    for expected_revision in [0, 1] {
        let mut old_request = original.clone();
        old_request.evaluation.expected_revision = expected_revision;
        let error = store
            .write_agent_evaluation(&old_request, candidate.clone(), &group)
            .await
            .expect_err("an evicted final Turn must not be written again");
        assert!(
            error.to_string().contains("was evicted at revision 1"),
            "{error:#}"
        );
    }
    assert!(
        store
            .replay_agent_evaluation("parent", &original)
            .await
            .is_err()
    );
    assert_eq!(last_run(&store.db).await?, (false, Some(first_at)));

    let (request, new_turn) = evaluation("a-0000", "source-0", "followup", 1, 20);
    let updated = store
        .write_agent_evaluation(&request, new_turn.clone(), &group)
        .await?;
    assert_eq!(updated.write, AgentEvaluationWrite::Updated);
    assert_eq!(updated.evaluation.revision, 2);
    assert_eq!(updated.evaluation.created_at, 10);
    let (request_b, candidate_b) = evaluation("b-new", "other-account", "first", 0, 20);
    let group_b = EvaluationGroup {
        scope: "supplier:b".into(),
        ..group.clone()
    };
    store
        .write_agent_evaluation(&request_b, candidate_b, &group_b)
        .await?;
    assert_eq!(last_run(&store.db).await?, (true, Some(first_at)));
    assert_eq!(counts(&store.db).await?[1].2, 1001);
    store.close().await?;

    let reopened = StudioStore::prepare_database(&path).await?;
    // The durable cut is not reset at restart. Even one millisecond before its
    // actual deadline the real SQLite rows are untouched.
    assert_eq!(last_run(&reopened.db).await?, (true, Some(first_at)));
    let cut = Instant::now();
    assert!(matches!(
        step(&reopened.db, &|| ClockSample {
            wall_ms: first_at + COOLDOWN_MS - 1, monotonic: cut,
        }, &mut Cooldown::default()).await?,
        Next::Wait(deadline) if deadline == cut + Duration::from_millis(1)
    ));
    assert_eq!(counts(&reopened.db).await?[1].2, 1001);
    // Advance an injected wall clock to the end of the window without making another
    // write. The real background worker must finish the last batch on its own.
    let started = tokio::time::Instant::now();
    reopened
        .evaluation_retention
        .start_with_clock(&reopened.db, move || ClockSample {
            wall_ms: first_at + COOLDOWN_MS - 50 + started.elapsed().as_millis() as i64,
            monotonic: Instant::now(),
        })
        .await;
    assert!(wait_for_scan(&reopened.db).await? >= first_at + COOLDOWN_MS);
    assert_eq!(
        counts(&reopened.db).await?,
        [
            (
                "supplier:a".into(),
                "another-model".into(),
                1,
                "c-0001".into()
            ),
            (
                "supplier:a".into(),
                "same-model".into(),
                1000,
                "a-0000".into()
            ),
            (
                "supplier:b".into(),
                "same-model".into(),
                1000,
                "b-0003".into()
            ),
        ]
    );
    assert_eq!(
        reopened
            .write_agent_evaluation(&request, new_turn, &group)
            .await?
            .write,
        AgentEvaluationWrite::Unchanged
    );
    assert!(
        !last_run(&reopened.db).await?.0,
        "replay is not a new cleanup request"
    );
    reopened.close().await
}

#[tokio::test]
async fn evaluation_retention_ignores_live_wall_jumps_and_caps_restart_rollback() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = StudioPaths::from_home(temp.path().to_owned()).database();
    let store = StudioStore::prepare_database(&path).await?;
    let group = EvaluationGroup::legacy("source", "same-model");
    let first_wall = 10 * COOLDOWN_MS;
    let start = Instant::now();
    let mut cooldown = Cooldown::default();
    let enqueue = |child: &str| evaluation(child, "source", "turn", 0, 10);
    let (request, candidate) = enqueue("first");
    store
        .write_agent_evaluation(&request, candidate, &group)
        .await?;
    step(
        &store.db,
        &|| ClockSample {
            wall_ms: first_wall,
            monotonic: start,
        },
        &mut cooldown,
    )
    .await?;
    assert_eq!(last_run(&store.db).await?, (false, Some(first_wall)));

    let (request, candidate) = enqueue("second");
    store
        .write_agent_evaluation(&request, candidate, &group)
        .await?;
    for wall_ms in [first_wall + 4 * COOLDOWN_MS, first_wall - 4 * COOLDOWN_MS] {
        assert!(matches!(
            step(&store.db, &|| ClockSample { wall_ms, monotonic: start + COOLDOWN - Duration::from_millis(1) }, &mut cooldown).await?,
            Next::Wait(deadline) if deadline == start + COOLDOWN
        ));
        assert_eq!(last_run(&store.db).await?, (true, Some(first_wall)));
    }
    let backward_wall = first_wall - 4 * COOLDOWN_MS;
    step(
        &store.db,
        &|| ClockSample {
            wall_ms: backward_wall,
            monotonic: start + COOLDOWN,
        },
        &mut cooldown,
    )
    .await?;
    assert_eq!(last_run(&store.db).await?, (false, Some(backward_wall)));

    let (request, candidate) = enqueue("third");
    store
        .write_agent_evaluation(&request, candidate, &group)
        .await?;
    store.close().await?;
    let reopened = StudioStore::prepare_database(&path).await?;
    let mut cooldown = Cooldown::default();
    let restart = start + 2 * COOLDOWN;
    let clock_after_rollback = backward_wall - 4 * COOLDOWN_MS;
    assert!(matches!(
        step(&reopened.db, &|| ClockSample { wall_ms: clock_after_rollback, monotonic: restart }, &mut cooldown).await?,
        Next::Wait(deadline) if deadline == restart + COOLDOWN
    ));
    step(
        &reopened.db,
        &|| ClockSample {
            wall_ms: clock_after_rollback,
            monotonic: restart + COOLDOWN,
        },
        &mut cooldown,
    )
    .await?;
    assert_eq!(
        last_run(&reopened.db).await?,
        (false, Some(clock_after_rollback))
    );
    reopened.close().await
}
