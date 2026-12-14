//! Shared typed read boundary for GUI, HTTP and the root's local query tools.
use super::StudioRuntime;
use crate::{
    DelegationModelDetail, DelegationModelDetails, DelegationModelList, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest,
};
use anyhow::Result;

impl StudioRuntime {
    fn delegation_models(&self) -> crate::session::delegation_models::DelegationModels {
        crate::session::delegation_models::DelegationModels {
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
    use crate::config::{ConfigPaths, ConfigRuntime, ConfigStore, StudioConfig};
    use crate::session::delegation_models::DelegationModels;
    use crate::studio::{StudioDirectoryState, StudioStore};
    use crate::{
        DelegationModelResult, GetDelegationModelRequest, GetDelegationModelsRequest,
        ListDelegationModelsRequest, StudioError, StudioErrorCode,
    };
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::ModelDefinition,
    };
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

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

    async fn projection(
        additional: impl IntoIterator<Item = (AccountId, AccountConfig)>,
    ) -> anyhow::Result<Projection> {
        let home = tempfile::tempdir()?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        config.models.accounts.extend(additional);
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
                    "http://127.0.0.1:1",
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
        let config = ConfigRuntime::initialize_current_for_test(
            ConfigStore::transient(paths, config, crate::config::test_config_environment()),
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )
        .expect("projection config initializes");
        use crate::studio::runtime::statistics;
        use crate::studio::storage::calls::CallsStore;
        let store = StudioStore::open_memory().await?;
        let events = StudioDirectoryState::new(
            store.clone(),
            ThreadWriteBehindWriter::new(store.product().clone()),
        );
        let calls = CallsStore::open(&store.product().paths().calls_database()).await?;
        let statistics =
            statistics::new_statistics_service(calls, events, "projection-test".into());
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
    async fn selector_exposes_official_usd_quote_only_for_the_priced_catalog_entry()
    -> anyhow::Result<()> {
        use pl_model::{config::ModelCatalogId, model::BillingPolicy};

        let mut bundled = AccountConfig::from_bundled_catalog(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Bundled",
                "http://127.0.0.1:1",
            ),
            ModelCatalogId::new("zhipu")?,
            vec![],
        );
        bundled.billing_policy = Some(BillingPolicy::NoCharge);
        let model = "glm-5-turbo";
        let free = "glm-4.7-flash";
        bundled.set_model_enabled(model, true)?;
        bundled.set_model_enabled(free, true)?;
        let manual = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Manual",
                "http://127.0.0.1:1",
            ),
            vec![ModelDefinition::compatible(model)],
        );
        let projection = projection([
            (AccountId::new("bundled")?, bundled),
            (AccountId::new("manual")?, manual),
        ])
        .await?;
        let batch = projection
            .models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![identity("bundled", model), identity("manual", model)],
                evaluation_page: None,
            })
            .await?;
        let wire = serde_json::to_value(batch)?;
        let priced = &wire["results"][0]["detail"];
        let unknown = &wire["results"][1]["detail"];
        assert_eq!(priced["billingKind"], "noCharge");
        assert_eq!(priced["officialUsdPrice"]["currency"], "USD");
        let rates = &priced["officialUsdPrice"]["rates"];
        assert!(rates["inputPerMtok"].is_string());
        assert!(rates["outputPerMtok"].is_string());
        assert!(rates["cacheReadPerMtok"].is_string());
        assert_eq!(priced["descriptor"]["billingPolicy"]["kind"], "unknown");
        assert!(priced["descriptor"].get("standardPricing").is_none());
        assert!(priced["descriptor"].get("accountPricing").is_none());
        assert_eq!(unknown["accountId"], "manual");
        assert!(unknown.get("officialUsdPrice").is_none());

        let list = projection
            .models
            .list_delegation_models(ListDelegationModelsRequest::default())
            .await?;
        let row = |account: &str, model: &str| {
            let item = list
                .models
                .iter()
                .find(|item| item.account_id == account && item.model_id == model)
                .expect("both same-name models are eligible");
            serde_json::to_value(item).unwrap()
        };
        let bundled = row("bundled", model);
        assert_eq!(bundled["billingKind"], priced["billingKind"]);
        assert_eq!(
            bundled["officialUsdPerMtok"],
            serde_json::json!({
                "input": rates["inputPerMtok"],
                "output": rates["outputPerMtok"],
                "cacheRead": rates["cacheReadPerMtok"],
            })
        );
        assert!(bundled.get("performance").is_none());
        assert!(bundled.get("recentEvaluations").is_none());
        assert!(bundled.get("descriptor").is_none());
        let zero = row("bundled", free);
        assert_eq!(zero["officialUsdPerMtok"]["input"], "0");
        assert_eq!(zero["officialUsdPerMtok"]["output"], "0");
        assert!(row("manual", model).get("officialUsdPerMtok").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn configured_comparison_rates_and_summary_reach_only_the_declared_candidate()
    -> anyhow::Result<()> {
        use pl_model::config::AccountModelCatalogConfig;
        let rates = serde_json::json!({"input": "0.15", "output": "0.6", "cacheRead": "0.003"});
        let mut model = ModelDefinition::compatible("model-00");
        model.base.description = Some("  Lightweight model for text search.  ".into());
        let mut account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Compare",
                "http://127.0.0.1:1",
            ),
            vec![model],
        );
        let AccountModelCatalogConfig::Explicit { models, .. } = &mut account.catalog else {
            unreachable!()
        };
        models[0].reference_usd_per_mtok = Some(serde_json::from_value(rates.clone())?);
        let projection = projection([(AccountId::new("compare")?, account)]).await?;
        let list = projection
            .models
            .list_delegation_models(Default::default())
            .await?;
        let entry = list
            .models
            .iter()
            .find(|m| m.account_id == "compare")
            .unwrap();
        assert_eq!(
            entry.summary.as_deref(),
            Some("Lightweight model for text search.")
        );
        let row = serde_json::to_value(entry)?;
        assert_eq!(row["referenceUsdPerMtok"], rates);
        assert!(row.get("officialUsdPerMtok").is_none());
        assert_eq!(row["billingKind"], "unknown");
        assert!(
            list.models
                .iter()
                .filter(|m| m.account_id != "compare")
                .all(|m| m.reference_usd_per_mtok.is_none())
        );
        let detail = projection
            .models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![identity("compare", "model-00")],
                evaluation_page: None,
            })
            .await?;
        let wire = serde_json::to_value(detail)?;
        let item = &wire["results"][0]["detail"];
        assert_eq!(item["referenceUsdPerMtok"], rates);
        assert!(item.get("officialUsdPrice").is_none());
        assert!(item["descriptor"].get("accountPricing").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn inventory_and_batch_projection_keep_identity_order_and_reject_invalid_batches() {
        let projection = projection([]).await.unwrap();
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
        let DelegationModelResult::Error {
            account_id,
            model_id,
            error,
        } = &batch.results[3]
        else {
            panic!("disabled model must be rejected by the delegation selector");
        };
        assert_eq!(
            (account_id.as_str(), model_id.as_str()),
            ("inventory", "disabled")
        );
        assert_eq!(error.code, StudioErrorCode::Unavailable);
        assert_eq!(error.reason(), Some("nativeModelDisabled"));
        let managed = models
            .get_delegation_model(identity("inventory", "disabled"))
            .await
            .unwrap();
        assert!(!managed.available);
        assert!(!managed.descriptor.enabled);
        assert!(managed.unavailable_reason.is_some());

        for index in [1, 4] {
            let DelegationModelResult::Error { error, .. } = &batch.results[index] else {
                panic!("expected missing identity at {index}")
            };
            assert_eq!(error.code, StudioErrorCode::NotFound);
        }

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
}
