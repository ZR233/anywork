use super::EvaluationGroup;
use crate::{
    AgentEvaluation, AgentEvaluationInput, AgentEvaluationOutcome, AgentTaskCategory,
    DelegationMode, DelegationPreference, EvaluateAgentRequest, NewThreadModelRoute,
    studio::store::StudioStore,
};
use anyhow::Result;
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
    let store = StudioStore::open_memory().await?;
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
            .product()
            .evaluations()
            .write(&request, candidate, &group.storage_group())
            .await?;
    }
    let shared = store
        .product()
        .evaluations()
        .page(&coding.storage_group(), std::num::NonZeroU32::MIN)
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
            .product()
            .evaluations()
            .page(&other.storage_group(), std::num::NonZeroU32::MIN)
            .await?
            .evaluations[0]
            .agent_id,
        "other-supplier"
    );
    let isolated = store
        .product()
        .evaluations()
        .page(&custom.storage_group(), std::num::NonZeroU32::MIN)
        .await?
        .evaluations;
    assert_eq!(isolated.len(), 1);
    assert_eq!(isolated[0].agent_id, "recreated");
    store.product().close().await
}
