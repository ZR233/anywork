//! Shared typed read boundary for GUI, HTTP and the root's local query tools.
use super::StudioRuntime;
use crate::{
    DelegationModelDetail, DelegationModelDetails, DelegationModelList, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest,
};
use anyhow::Result;

impl StudioRuntime {
    fn delegation_models(&self) -> crate::thread_assembler::delegation_models::DelegationModels {
        crate::thread_assembler::delegation_models::DelegationModels {
            config: self.config_runtime.clone(),
            store: self.store.clone(),
            statistics: self.statistics.clone(),
        }
    }

    /// Reads the complete qualified candidate inventory without network I/O or settings mutations.
    pub async fn list_delegation_models(
        &self,
        request: ListDelegationModelsRequest,
    ) -> Result<DelegationModelList> {
        self.delegation_models()
            .list_delegation_models(request)
            .await
    }

    /// Reads one exact current account member, including unavailability and recent evaluations.
    pub async fn get_delegation_model(
        &self,
        request: GetDelegationModelRequest,
    ) -> Result<DelegationModelDetail> {
        self.delegation_models().get_delegation_model(request).await
    }
    /// Reads candidate details and recent feedback together, preserving each item's failure.
    pub async fn get_delegation_models(
        &self,
        request: GetDelegationModelsRequest,
    ) -> Result<DelegationModelDetails> {
        self.delegation_models()
            .get_delegation_models(request)
            .await
    }
}

#[cfg(test)]
mod projection {
    use std::num::NonZeroU32;

    use crate::config::{ConfigPaths, ConfigRuntime, ConfigStore, StudioConfig};
    use crate::studio::evaluation_identity::EvaluationGroup;
    use crate::studio::storage::write_behind::ThreadWriteBehindWriter;
    use crate::studio::{StatisticsService, StudioDirectoryState, StudioStore};
    use crate::thread_assembler::delegation_models::DelegationModels;
    use crate::{
        AgentEvaluation, AgentEvaluationInput, AgentEvaluationOutcome, AgentTaskCategory,
        DelegationMode, DelegationModelDetail, DelegationModelDetails, DelegationModelResult,
        DelegationPreference, EvaluateAgentRequest, GetDelegationModelRequest,
        GetDelegationModelsRequest, ListDelegationModelsRequest, NewThreadModelRoute, StudioError,
        StudioErrorCode,
    };
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::ModelDefinition,
    };

    fn identity(account: &str, model: &str) -> GetDelegationModelRequest {
        GetDelegationModelRequest {
            account_id: account.into(),
            model_id: model.into(),
        }
    }

    struct Projection {
        models: DelegationModels,
        _home: tempfile::TempDir,
    }

    async fn projection() -> anyhow::Result<Projection> {
        let home = tempfile::tempdir()?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let account_id = AccountId::new("inventory")?;
        let mut models: Vec<_> = (0..13)
            .map(|index| {
                let mut model = ModelDefinition::compatible(&format!("model-{index:02}"));
                model.base.description = Some(if index == 12 {
                    "界".repeat(300)
                } else {
                    "Synthetic candidate description".into()
                });
                model
            })
            .collect();
        models.push(ModelDefinition::compatible("disabled"));
        let mut account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Inventory",
                "http://127.0.0.1:1",
            ),
            models,
        );
        account.set_model_enabled("disabled", false)?;
        config.models.accounts.insert(account_id.clone(), account);
        let mut second = ModelDefinition::compatible("model-00");
        second.base.description = Some("Other account description".into());
        config.models.accounts.insert(
            AccountId::new("second")?,
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Second",
                    // A distinct service keeps its evaluation group separate from `inventory`.
                    "http://127.0.0.1:2",
                ),
                vec![second],
            ),
        );
        for route in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *route = ModelRouteConfig {
                account_id: account_id.clone(),
                model_id: "model-00".into(),
                effort: None,
            };
        }
        let paths = ConfigPaths::from_config_dir(home.path());
        let config = ConfigRuntime::initialize_for_test(ConfigStore::transient(paths, config))
            .expect("projection config initializes");
        let store = StudioStore::open_memory().await?;
        let events =
            StudioDirectoryState::new(store.clone(), ThreadWriteBehindWriter::new(store.clone()));
        let statistics = StatisticsService::new(store.clone(), events, "projection-test".into());
        Ok(Projection {
            models: DelegationModels {
                config,
                store,
                statistics,
            },
            _home: home,
        })
    }

    #[tokio::test]
    async fn inventory_and_batch_projection_keep_identity_order_and_reject_invalid_batches() {
        let projection = projection().await.unwrap();
        let models = &projection.models;
        let inventory = models
            .list_delegation_models(ListDelegationModelsRequest::default())
            .await
            .unwrap();
        assert_eq!(inventory.models.len(), 14);
        assert_eq!(inventory.models[12].model_id, "model-12");
        assert_eq!(
            inventory.models[12]
                .summary
                .as_ref()
                .unwrap()
                .chars()
                .count(),
            240
        );
        assert_eq!(inventory.models[13].account_id, "second");
        assert!(
            inventory
                .models
                .iter()
                .all(|model| model.model_id != "disabled")
        );
        let wire = serde_json::to_value(&inventory).unwrap();
        assert!(wire.get("nextCursor").is_none());
        assert!(wire["models"][0].get("pricing").is_none());
        assert!(wire["models"][0].get("evaluations").is_none());

        for candidates in inventory.models.chunks(crate::DELEGATION_MODEL_DETAILS_MAX) {
            let details = models
                .get_delegation_models(GetDelegationModelsRequest {
                    models: candidates
                        .iter()
                        .map(|candidate| identity(&candidate.account_id, &candidate.model_id))
                        .collect(),
                    evaluation_page: None,
                })
                .await
                .unwrap();
            assert_eq!(details.catalog_revision, inventory.catalog_revision);
            assert_eq!(details.results.len(), candidates.len());
            for (result, candidate) in details.results.into_iter().zip(candidates) {
                let DelegationModelResult::Found { detail, .. } = result else {
                    panic!("listed candidate had no details: {result:?}");
                };
                assert_eq!(detail.account_id, candidate.account_id);
                assert_eq!(detail.descriptor.model_id, candidate.model_id);
                assert_eq!(detail.billing_kind, candidate.billing_kind);
                assert!(detail.available);
            }
        }

        let batch = models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![
                    identity("second", "model-00"),
                    identity("inventory", "withdrawn"),
                    identity("inventory", "model-00"),
                    identity("inventory", "disabled"),
                    identity("missing", "model-00"),
                ],
                evaluation_page: None,
            })
            .await
            .unwrap();
        assert_eq!(batch.results.len(), 5);
        for (index, account) in [(0, "second"), (2, "inventory")] {
            let DelegationModelResult::Found {
                account_id,
                model_id,
                detail,
            } = &batch.results[index]
            else {
                panic!("expected detail at {index}")
            };
            assert_eq!(account_id, account);
            assert_eq!(detail.account_id, *account_id);
            assert_eq!(detail.descriptor.model_id, *model_id);
            assert!(detail.available);
            assert!(detail.unavailable_reason.is_none());
            assert!(detail.recent_evaluations.is_empty());
            assert_eq!(detail.evaluations.rated_samples, 0);
            assert_eq!(detail.performance.sample_count, 0);
        }
        for index in [1, 4] {
            let DelegationModelResult::Error { error, .. } = &batch.results[index] else {
                panic!("expected missing identity at {index}")
            };
            assert_eq!(error.code, StudioErrorCode::NotFound);
        }

        let DelegationModelResult::Error { error, .. } = &batch.results[3] else {
            panic!("expected typed disablement for an exact model identity");
        };
        assert_eq!(error.code, StudioErrorCode::Unavailable);
        assert_eq!(error.reason(), Some("nativeModelDisabled"));

        let rejected = models
            .get_delegation_models(GetDelegationModelsRequest {
                models: Vec::new(),
                evaluation_page: None,
            })
            .await
            .unwrap_err();
        assert_eq!(
            rejected.downcast_ref::<StudioError>().unwrap().code,
            StudioErrorCode::InvalidArgument
        );
    }

    /// The group detail reads must use, derived from the same config the projection reads.
    fn evaluation_group(config: &StudioConfig, account: &str, model: &str) -> EvaluationGroup {
        let account = config
            .models
            .accounts
            .get(&AccountId::new(account).expect("test account identity"))
            .expect("configured test account");
        let entry = account
            .effective_catalog(None)
            .expect("test account catalog")
            .into_iter()
            .find(|entry| entry.model.base.slug == model)
            .expect("configured test model");
        EvaluationGroup::for_binding(account, &entry.model)
            .expect("test evaluation identity")
            .expect("compatible endpoint has a service identity")
    }

    async fn record_evaluation(
        models: &DelegationModels,
        account: &str,
        model: &str,
        agent: &str,
        outcome: AgentEvaluationOutcome,
        score: u8,
        updated_at: i64,
    ) {
        let group = {
            let snapshot = models.config.read().expect("config snapshot");
            evaluation_group(&snapshot.config, account, model)
        };
        let comment = format!("review for {agent}");
        let evaluation = AgentEvaluationInput {
            expected_turn_id: format!("turn-{agent}"),
            expected_revision: 0,
            task_category: AgentTaskCategory::Coding,
            outcome,
            quality: Some(score),
            instruction_following: Some(score),
            comment: comment.clone(),
        };
        let candidate = AgentEvaluation {
            agent_id: agent.into(),
            parent_agent_id: "parent".into(),
            model: NewThreadModelRoute {
                account_id: account.into(),
                model_id: model.into(),
                effort: None,
            },
            profile_id: "executor".into(),
            mode: DelegationMode::Profile,
            preference: DelegationPreference::Balanced,
            turn_id: evaluation.expected_turn_id.clone(),
            revision: 0,
            task_category: evaluation.task_category,
            outcome,
            quality: evaluation.quality,
            instruction_following: evaluation.instruction_following,
            comment,
            created_at: updated_at,
            updated_at,
        };
        models
            .store
            .write_agent_evaluation(
                &EvaluateAgentRequest {
                    target: agent.into(),
                    evaluation,
                },
                candidate,
                &group,
            )
            .await
            .expect("evaluation is written");
    }

    fn found(details: &DelegationModelDetails, index: usize) -> &DelegationModelDetail {
        let DelegationModelResult::Found { detail, .. } = &details.results[index] else {
            panic!("expected detail at {index}: {:?}", details.results[index]);
        };
        detail
    }

    fn agent_ids(detail: &DelegationModelDetail) -> Vec<&str> {
        detail
            .recent_evaluations
            .iter()
            .map(|evaluation| evaluation.agent_id.as_str())
            .collect()
    }

    #[tokio::test]
    async fn evaluation_pages_are_shared_bounded_and_keep_the_newest_summary() {
        let projection = projection().await.unwrap();
        let models = &projection.models;
        // Twenty-one rows share one timestamp, so ordering must fall back to the stable agent id:
        // the newest ten are the passing rows, the eleven older ones failed.
        for index in 0..21u8 {
            let (outcome, score) = if index < 11 {
                (AgentEvaluationOutcome::Failed, 1)
            } else {
                (AgentEvaluationOutcome::Passed, 5)
            };
            record_evaluation(
                models,
                "inventory",
                "model-00",
                &format!("eval-{index:02}"),
                outcome,
                score,
                1_000,
            )
            .await;
        }
        record_evaluation(
            models,
            "second",
            "model-00",
            "other-eval",
            AgentEvaluationOutcome::Passed,
            4,
            1_000,
        )
        .await;

        let request = |page: Option<u32>| GetDelegationModelsRequest {
            models: vec![
                identity("inventory", "model-00"),
                identity("second", "model-00"),
            ],
            evaluation_page: page.map(|page| NonZeroU32::new(page).expect("nonzero page")),
        };
        let latest = models.get_delegation_models(request(None)).await.unwrap();
        let first = models
            .get_delegation_models(request(Some(1)))
            .await
            .unwrap();
        let second = models
            .get_delegation_models(request(Some(2)))
            .await
            .unwrap();
        let third = models
            .get_delegation_models(request(Some(3)))
            .await
            .unwrap();
        let past_end = models
            .get_delegation_models(request(Some(4)))
            .await
            .unwrap();
        let max_page = models
            .get_delegation_models(request(Some(u32::MAX)))
            .await
            .unwrap();

        // Omitting the page and asking for page 1 read the same newest ten evaluations.
        let window: Vec<String> = (11..21)
            .rev()
            .map(|index| format!("eval-{index:02}"))
            .collect();
        let window: Vec<&str> = window.iter().map(String::as_str).collect();
        assert_eq!(agent_ids(found(&first, 0)), window);
        assert_eq!(agent_ids(found(&latest, 0)), window);
        assert!(found(&first, 0).has_more_evaluations);
        // The second page holds rows eleven to twenty and still reports an older page.
        let second_window: Vec<String> = (1..11)
            .rev()
            .map(|index| format!("eval-{index:02}"))
            .collect();
        let second_window: Vec<&str> = second_window.iter().map(String::as_str).collect();
        assert_eq!(agent_ids(found(&second, 0)), second_window);
        assert!(found(&second, 0).has_more_evaluations);
        // The last page holds the remaining row and states that nothing older follows.
        assert_eq!(agent_ids(found(&third, 0)), ["eval-00"]);
        assert!(!found(&third, 0).has_more_evaluations);
        // A page past the end is a legal empty read, not a failure.
        assert!(agent_ids(found(&past_end, 0)).is_empty());
        assert!(!found(&past_end, 0).has_more_evaluations);
        // The largest legal page binds the largest offset without overflowing it.
        assert!(agent_ids(found(&max_page, 0)).is_empty());
        assert!(!found(&max_page, 0).has_more_evaluations);

        // The rating summary always describes the newest ten, independent of the requested page.
        for details in [&latest, &first, &second, &third, &past_end, &max_page] {
            let summary = &found(details, 0).evaluations;
            assert_eq!(
                (
                    summary.window,
                    summary.rated_samples,
                    summary.passed,
                    summary.failed,
                    summary.not_rated
                ),
                (10, 10, 10, 0, 0)
            );
            assert_eq!(summary.average_quality, Some(5.0));
            assert_eq!(summary.average_instruction_following, Some(5.0));
        }

        // Confirmed supplier/model grouping still isolates the same model on another service.
        assert_eq!(agent_ids(found(&first, 1)), ["other-eval"]);
        assert!(!found(&first, 1).has_more_evaluations);
        assert!(agent_ids(found(&second, 1)).is_empty());
        assert_eq!(found(&latest, 1).evaluations.rated_samples, 1);

        // The model-visible wire output always states whether an older page exists.
        let wire = serde_json::to_value(&second).unwrap();
        assert_eq!(wire["results"][0]["detail"]["hasMoreEvaluations"], true);
        assert_eq!(
            wire["results"][0]["detail"]["recentEvaluations"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        let wire = serde_json::to_value(&third).unwrap();
        assert_eq!(wire["results"][0]["detail"]["hasMoreEvaluations"], false);
    }

    #[tokio::test]
    async fn batch_admission_stays_per_identity_on_a_requested_page() {
        let projection = projection().await.unwrap();
        let paged = projection
            .models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![
                    identity("second", "model-00"),
                    identity("inventory", "disabled"),
                    identity("missing", "model-00"),
                ],
                evaluation_page: NonZeroU32::new(2),
            })
            .await
            .unwrap();
        assert_eq!(paged.results.len(), 3);
        let DelegationModelResult::Found { account_id, .. } = &paged.results[0] else {
            panic!("expected the enabled identity at 0");
        };
        assert_eq!(account_id, "second");
        let DelegationModelResult::Error {
            error, model_id, ..
        } = &paged.results[1]
        else {
            panic!("expected the disabled identity to stay rejected at 1");
        };
        assert_eq!(model_id, "disabled");
        assert_eq!(
            (error.code, error.reason()),
            (StudioErrorCode::Unavailable, Some("nativeModelDisabled"))
        );
        let DelegationModelResult::Error { error, .. } = &paged.results[2] else {
            panic!("expected the unknown identity to stay rejected at 2");
        };
        assert_eq!(error.code, StudioErrorCode::NotFound);
    }
}
