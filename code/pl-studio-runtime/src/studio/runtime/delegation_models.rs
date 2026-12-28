//! Shared typed read boundary for GUI, HTTP and the root's local query tools.
use super::StudioRuntime;
use crate::{
    DelegationModelDetail, DelegationModelDetails, DelegationModelList, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest,
};
use anyhow::Result;

#[derive(Clone, Copy)]
pub struct StudioDelegationHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn delegation(&self) -> StudioDelegationHandle<'_> {
        StudioDelegationHandle { runtime: self }
    }
}

impl StudioDelegationHandle<'_> {
    fn models(self) -> crate::session::delegation_models::DelegationModels {
        crate::session::delegation_models::DelegationModels {
            config: self.runtime.config_runtime.clone(),
            account_usage: None,
            store: self.runtime.store.clone(),
            statistics: self.runtime.statistics.clone(),
            selection: None,
        }
    }

    /// Unscoped management read of eligible Native models; never starts an ACP probe.
    pub async fn list_models(
        self,
        request: ListDelegationModelsRequest,
    ) -> Result<DelegationModelList> {
        self.models().list_delegation_models(request).await
    }

    /// Reads one exact current account member, including unavailability and recent evaluations.
    pub async fn get_model(
        self,
        request: GetDelegationModelRequest,
    ) -> Result<DelegationModelDetail> {
        self.models().get_delegation_model(request).await
    }

    /// Unscoped management read of Native details and recent feedback, with per-item failures.
    pub async fn get_models(
        self,
        request: GetDelegationModelsRequest,
    ) -> Result<DelegationModelDetails> {
        self.models().get_delegation_models(request).await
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
        model::CatalogModel,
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
                let mut model = CatalogModel::compatible(&format!("model-{index:02}"));
                model.spec.metadata.description = Some(if index == 12 {
                    "界".repeat(300)
                } else {
                    "Synthetic candidate description".into()
                });
                model
            })
            .collect();
        models.push(CatalogModel::compatible("disabled"));
        let mut account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Inventory",
                "http://127.0.0.1:1",
            ),
            models,
        );
        account.set_model_enabled("disabled", false)?;
        config.models.accounts.insert(account_id.clone(), account);
        let mut second = CatalogModel::compatible("model-00");
        second.spec.metadata.description = Some("Other account description".into());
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
        use pl_studio_statistics::ledger::calls::CallsStore;
        let store = StudioStore::open_memory().await?;
        let bus = pl_bus::Bus::new();
        let events = StudioDirectoryState::new(
            store.clone(),
            ThreadWriteBehindWriter::new(store.product().clone()),
            bus.clone(),
        );
        let calls =
            CallsStore::open_with_bus(&store.product().paths().calls_database(), bus.clone())
                .await?;
        let statistics =
            statistics::new_statistics_service(calls, events, "projection-test".into(), bus);
        Ok(Projection {
            models: DelegationModels {
                config,
                account_usage: None,
                store,
                statistics,
                selection: None,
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
        let guided = "glm-5.3";
        bundled.set_model_enabled(guided, true)?;
        let manual = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Manual",
                "http://127.0.0.1:1",
            ),
            vec![
                CatalogModel::compatible(model),
                CatalogModel::compatible(guided),
            ],
        );
        let projection = projection([
            (AccountId::new("bundled")?, bundled),
            (AccountId::new("manual")?, manual),
        ])
        .await?;
        let batch = projection
            .models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![
                    identity("bundled", model),
                    identity("manual", model),
                    identity("bundled", guided),
                ],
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
                .accounts
                .iter()
                .find(|a| a.account_id == account)
                .unwrap()
                .models
                .iter()
                .find(|item| item.model_id == model)
                .expect("both same-name models are eligible");
            serde_json::to_value(item).unwrap()
        };
        let limits = &wire["results"][2]["detail"]["guide"]["limitations"];
        assert!(limits.as_array().is_some_and(|items| !items.is_empty()));
        assert_eq!(&row("bundled", guided)["limitations"], limits);
        assert!(row("manual", guided).get("limitations").is_none());
        let bundled = row("bundled", model);
        let wire = serde_json::to_value(&list)?;
        let account = &wire["accounts"][0];
        assert_eq!(account["accountId"], "bundled");
        assert_eq!(account["billingKind"], priced["billingKind"]);
        assert_eq!(account["billingPolicyExplicit"], true);
        for key in [
            "billingKind",
            "accountId",
            "accountName",
            "billingPolicyExplicit",
        ] {
            assert!(bundled.get(key).is_none());
        }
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
        let rates = serde_json::json!({"input": "0.15", "output": "0.6", "cacheRead": "0.003"});
        let mut model = CatalogModel::compatible("model-00");
        model.spec.metadata.description = Some("  Lightweight model for text search.  ".into());
        let mut account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Compare",
                "http://127.0.0.1:1",
            ),
            vec![model],
        );
        account
            .catalog
            .models
            .get_mut("model-00")
            .unwrap()
            .reference_usd_per_mtok = Some(serde_json::from_value(rates.clone())?);
        let projection = projection([(AccountId::new("compare")?, account)]).await?;
        let list = projection
            .models
            .list_delegation_models(Default::default())
            .await?;
        let account = list
            .accounts
            .iter()
            .find(|m| m.account_id == "compare")
            .unwrap();
        let entry = &account.models[0];
        assert_eq!(
            entry.summary.as_deref(),
            Some("Lightweight model for text search.")
        );
        let row = serde_json::to_value(entry)?;
        assert_eq!(row["referenceUsdPerMtok"], rates);
        assert!(row.get("officialUsdPerMtok").is_none());
        assert_eq!(serde_json::to_value(account)?["billingKind"], "unknown");
        assert!(
            list.accounts
                .iter()
                .filter(|m| m.account_id != "compare")
                .flat_map(|a| &a.models)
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
    async fn account_billing_is_grouped_and_filtering_omits_empty_accounts() -> anyhow::Result<()> {
        use crate::{AccountTariff, BillingPolicy, OveragePolicy};
        let mut entries = Vec::new();
        for (id, policy) in [
            (
                "pay",
                BillingPolicy::Metered {
                    tariff: AccountTariff::Unknown,
                },
            ),
            (
                "plan",
                BillingPolicy::Subscription {
                    overage: OveragePolicy::Metered(AccountTariff::Unknown),
                },
            ),
            (
                "included",
                BillingPolicy::Subscription {
                    overage: OveragePolicy::Included,
                },
            ),
        ] {
            let mut account = AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    id,
                    "http://127.0.0.1:1",
                ),
                vec![
                    CatalogModel::compatible("two"),
                    CatalogModel::compatible("one"),
                ],
            );
            account.billing_policy = Some(policy);
            entries.push((AccountId::new(id)?, account));
        }
        let projection = projection(entries).await?;
        let models = &projection.models;
        let list = models.list_delegation_models(Default::default()).await?;
        let group = |id: &str| list.accounts.iter().find(|a| a.account_id == id).unwrap();
        assert_eq!(group("plan").metered_overage, Some(true));
        assert_eq!(group("included").metered_overage, Some(false));
        let filtered = models
            .list_delegation_models(ListDelegationModelsRequest {
                billing_kind: Some(group("pay").billing_kind),
                ..Default::default()
            })
            .await?;
        let wire = serde_json::to_value(filtered)?;
        let accounts = wire["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 1);
        let pay = &accounts[0];
        assert_eq!(pay["accountId"], "pay");
        assert_eq!(pay["billingKind"], "metered");
        assert_eq!(pay["billingPolicyExplicit"], true);
        assert!(pay.get("meteredOverage").is_none());
        assert_eq!(pay["models"][0]["modelId"], "one");
        assert_eq!(pay["models"][1]["modelId"], "two");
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
        assert_eq!(inventory.accounts.len(), 2);
        let first = &inventory.accounts[0];
        assert_eq!(first.account_id, "inventory");
        assert_eq!(first.models.len(), 13);
        assert_eq!(first.models[12].model_id, "model-12");
        assert_eq!(
            first.models[12].summary.as_ref().unwrap().chars().count(),
            240
        );
        assert_eq!(inventory.accounts[1].account_id, "second");
        let wire = serde_json::to_value(&inventory).unwrap();
        assert!(wire.get("models").is_none());
        let row = &wire["accounts"][0]["models"][0];
        assert!(row.get("pricing").is_none());
        assert!(row.get("evaluations").is_none());
        let candidates: Vec<_> = inventory
            .accounts
            .iter()
            .flat_map(|a| a.models.iter().map(move |m| (a, m)))
            .collect();
        assert_eq!(candidates.len(), 14);
        assert!(candidates.iter().all(|(_, m)| m.model_id != "disabled"));
        for candidates in candidates.chunks(crate::DELEGATION_MODEL_DETAILS_MAX) {
            let details = models
                .get_delegation_models(GetDelegationModelsRequest {
                    models: candidates
                        .iter()
                        .map(|(a, m)| identity(&a.account_id, &m.model_id))
                        .collect(),
                    evaluation_page: None,
                })
                .await
                .unwrap();
            assert_eq!(details.catalog_revision, inventory.catalog_revision);
            assert_eq!(details.results.len(), candidates.len());
            for (result, (account, candidate)) in details.results.into_iter().zip(candidates) {
                let DelegationModelResult::Found { detail, .. } = result else {
                    panic!("listed candidate had no details: {result:?}");
                };
                assert_eq!(detail.account_id, account.account_id);
                assert_eq!(detail.descriptor.model_id, candidate.model_id);
                assert_eq!(detail.billing_kind, account.billing_kind);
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
