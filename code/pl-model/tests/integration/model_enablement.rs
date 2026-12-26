//! 模型启用、统一选择资格、路由准入与选模资料的公开行为。
//!
//! 这些用例只通过 pl-model 的公开 API 验证完整能力：禁用必须真正挡住执行，而不是只多一个
//! 字段；资料与计费类别必须绑定精确目录成员，不能靠同名或默认值蒙对。
use pl_model::config::BillingKind;
use pl_model::config::{
    AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelCatalogId,
    ModelRouteAvailability, ModelRouteConfig, ReasoningEffort, builtin_account_catalog,
    model_descriptor, selection_guide_descriptor,
};
use pl_model::model::{
    CatalogModel, ModelSelectionGuide, ModelSelectionSource, ModelSelectionSourceKind, ModelType,
    bundled_selection_guide,
};
use pretty_assertions::assert_eq;

fn openai_account() -> AccountConfig {
    AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(None),
        ModelCatalogId::new("openai").unwrap(),
        Vec::new(),
    )
}

fn member(account: &AccountConfig, model_id: &str) -> pl_model::config::AccountModelEntry {
    account
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .find(|entry| entry.model.spec.metadata.model_id == model_id)
        .unwrap_or_else(|| panic!("{model_id} must stay in the effective catalog"))
}

fn selectable_ids(account: &AccountConfig) -> Vec<String> {
    account
        .selectable_catalog(Some(ModelType::Text))
        .unwrap()
        .into_iter()
        .map(|entry| entry.model.spec.metadata.model_id)
        .collect()
}

#[test]
fn bundled_models_missing_from_a_successful_inventory_require_explicit_enablement() {
    let mut account = openai_account();
    assert!(member(&account, "gpt-6-luna").enabled);
    account.set_model_catalog_overlay(Vec::new()).unwrap();
    let missing = member(&account, "gpt-6-luna");
    assert_eq!(
        missing.origin,
        pl_model::config::AccountModelOrigin::Bundled
    );
    assert!(!missing.enabled);
    assert!(
        account
            .effective_catalog(None)
            .unwrap()
            .iter()
            .all(|entry| !entry.enabled)
    );
    assert!(selectable_ids(&account).is_empty());
    assert!(
        account
            .model_selection_guide("gpt-6-luna")
            .unwrap()
            .is_some()
    );
    assert!(account.model_enabled_overrides().is_empty());
    let account_id = AccountId::new("missing").unwrap();
    let role = AgentRoleId::new("executor").unwrap();
    let route = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: "gpt-6-luna".into(),
        effort: missing.model.default_effort().map(ReasoningEffort::new),
    };
    let mut config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into(),
        routes: [(role.clone(), route.clone())].into(),
    };
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelDisabled {
            account_id: account_id.clone(),
            model_id: route.model_id.clone(),
        }
    );
    assert!(config.resolve_route(role.clone(), &route).is_err());
    config
        .accounts
        .get_mut(&account_id)
        .unwrap()
        .set_model_enabled("gpt-6-luna", true)
        .unwrap();
    let bytes = serde_json::to_vec(&config.accounts[&account_id]).unwrap();
    let mut reopened: AccountConfig = serde_json::from_slice(&bytes).unwrap();
    reopened.set_model_catalog_overlay(Vec::new()).unwrap();
    assert!(member(&reopened, "gpt-6-luna").enabled);
    config.accounts.insert(account_id, reopened);
    config.reconcile_model_catalog().unwrap();
    assert!(config.resolve_route(role, &route).is_ok());
    assert_eq!(config.routes.values().next(), Some(&route));
}

#[test]
fn retired_openai_model_is_unavailable_for_an_existing_route() {
    let account_id = AccountId::new("openai").unwrap();
    let route = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: "gpt-5.5".into(),
        effort: Some(ReasoningEffort::new("low")),
    };
    let config = AgentModelConfig {
        accounts: [(account_id.clone(), openai_account())].into(),
        routes: [(AgentRoleId::new("executor").unwrap(), route.clone())].into(),
    };
    config.validate_declarations().unwrap();
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelUnavailable {
            account_id,
            model_id: route.model_id,
        }
    );
}

/// 禁用保留成员、来源与其他覆盖，只是把它从选择资格里排除。
#[test]
fn disabled_model_stays_in_catalog_but_loses_selection_qualification() {
    let mut account = openai_account();
    let total = account.effective_catalog(None).unwrap().len();
    account
        .set_model_connection_mode("gpt-6-luna", pl_model::protocol::ConnectionMode::Http)
        .unwrap();
    account
        .set_model_auto_compact_override("gpt-6-luna", Some(123_456))
        .unwrap();
    account.set_model_enabled("gpt-6-luna", false).unwrap();

    // 完整目录（管理页）仍保留成员、来源与覆盖。
    assert_eq!(account.effective_catalog(None).unwrap().len(), total);
    let disabled = member(&account, "gpt-6-luna");
    assert_eq!(
        disabled.origin,
        pl_model::config::AccountModelOrigin::Bundled
    );
    assert!(!disabled.enabled);
    assert_eq!(disabled.context.auto_compact_limit, Some(123_456));
    assert_eq!(
        account.connection_overrides().get("gpt-6-luna"),
        Some(&pl_model::protocol::ConnectionMode::Http)
    );
    assert!(!model_descriptor(&disabled).enabled);
    assert!(
        model_descriptor(&disabled)
            .type_support
            .iter()
            .all(|support| support.exclusions.is_empty()),
        "启用意图不能改写类型资格"
    );

    // 选择资格排除禁用项，同时保留其他合格成员。
    let selectable = selectable_ids(&account);
    assert!(!selectable.contains(&"gpt-6-luna".to_string()));
    assert!(selectable.contains(&"gpt-6-astra".to_string()));

    // 重新启用恢复选择资格，且不产生新的成员或覆盖。
    account.set_model_enabled("gpt-6-luna", true).unwrap();
    assert_eq!(
        account.model_enabled_overrides().get("gpt-6-luna"),
        Some(&true)
    );
    assert!(selectable_ids(&account).contains(&"gpt-6-luna".to_string()));
    assert_eq!(account.effective_catalog(None).unwrap().len(), total);
}

/// 同名模型不会被另一个账号的禁用状态污染。
#[test]
fn disabled_models_do_not_cross_account_boundaries() {
    let mut disabled_account = openai_account();
    let other_account = openai_account();
    disabled_account
        .set_model_enabled("gpt-6-astra", false)
        .unwrap();

    assert!(!selectable_ids(&disabled_account).contains(&"gpt-6-astra".to_string()));
    assert!(selectable_ids(&other_account).contains(&"gpt-6-astra".to_string()));
    assert!(member(&other_account, "gpt-6-astra").enabled);
}

/// 未知成员被拒绝且状态零修改；重复切换是幂等的。
#[test]
fn set_model_enabled_rejects_unknown_members_without_mutation() {
    let mut account = openai_account();
    account.set_model_enabled("gpt-6-luna", false).unwrap();
    let before = account.model_enabled_overrides().clone();
    assert!(account.set_model_enabled("not-a-member", false).is_err());
    assert!(account.set_model_enabled("not-a-member", true).is_err());
    assert_eq!(account.model_enabled_overrides(), before);
    account.set_model_enabled("gpt-6-luna", false).unwrap();
    assert_eq!(account.model_enabled_overrides(), before);
    account.set_model_enabled("gpt-6-luna", true).unwrap();
    account.set_model_enabled("gpt-6-luna", true).unwrap();
    assert_eq!(
        account.model_enabled_overrides().get("gpt-6-luna"),
        Some(&true)
    );
}

/// 撤下再出现的同一成员继续应用保存的禁用覆盖，且不误判为配置损坏。
#[test]
fn disabled_member_survives_withdrawal_and_reappearance() {
    let mut account = openai_account();
    let inventory = account.effective_models(None).unwrap();
    account
        .set_model_catalog_overlay(inventory.clone())
        .unwrap();
    account.set_model_enabled("gpt-6-luna", false).unwrap();

    let withdrawn = inventory
        .iter()
        .filter(|model| model.spec.metadata.model_id != "gpt-6-luna")
        .cloned()
        .collect::<Vec<CatalogModel>>();
    account.set_model_catalog_overlay(withdrawn).unwrap();
    assert_eq!(
        account.model_enabled_overrides().get("gpt-6-luna"),
        Some(&false)
    );
    assert_eq!(
        member(&account, "gpt-6-luna").origin,
        pl_model::config::AccountModelOrigin::Bundled
    );
    assert!(!member(&account, "gpt-6-luna").enabled);
    let id = AccountId::new("openai-main").unwrap();
    account.validate_declarations(&id).unwrap();

    account.set_model_catalog_overlay(inventory).unwrap();
    let restored = member(&account, "gpt-6-luna");
    assert!(!restored.enabled);
    assert_eq!(
        restored.origin,
        pl_model::config::AccountModelOrigin::Online
    );
    assert!(!selectable_ids(&account).contains(&"gpt-6-luna".to_string()));
}

/// 禁用让已有路由明确不可用但不改写声明；严格解析拒绝构造请求。
#[test]
fn disabled_route_is_unavailable_but_declarations_stay_intact() {
    let mut account = openai_account();
    let effort = account
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| model.spec.metadata.model_id == "gpt-6-astra")
        .unwrap()
        .default_effort()
        .map(ReasoningEffort::new);
    let account_id = AccountId::new("openai-main").unwrap();
    let role = AgentRoleId::new("executor").unwrap();
    let route = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: "gpt-6-astra".into(),
        effort,
    };
    account.set_model_enabled("gpt-6-astra", false).unwrap();
    let mut config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into(),
        routes: [(role.clone(), route.clone())].into(),
    };

    // 声明仍然合法：禁用是 desired 状态，不是配置损坏。
    config.validate_declarations().unwrap();
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelDisabled {
            account_id: account_id.clone(),
            model_id: "gpt-6-astra".into(),
        }
    );
    let error = config.resolve(&role).unwrap_err().to_string();
    assert!(
        error.contains("disabled"),
        "resolve must name the disabled model, got {error}"
    );
    assert!(config.validate().is_err());
    assert_eq!(config.routes[&role], route);

    // 重新启用后同一声明恢复可用，选择没有被自动替换。
    config
        .accounts
        .get_mut(&account_id)
        .unwrap()
        .set_model_enabled("gpt-6-astra", true)
        .unwrap();
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::Available
    );
    config.validate().unwrap();
    let resolved = config.resolve(&role).unwrap();
    assert_eq!(resolved.model.spec.metadata.model_id, "gpt-6-astra");
}

/// 已解析目录缓存不能把禁用成员重新投影成可用。
#[test]
fn resolved_catalog_cache_keeps_disabled_members_unselectable() {
    let mut config = AgentModelConfig {
        accounts: [(AccountId::new("openai-main").unwrap(), openai_account())].into(),
        routes: Default::default(),
    };
    config.reconcile_model_catalog().unwrap();

    let account = config
        .accounts
        .get_mut(&AccountId::new("openai-main").unwrap())
        .unwrap();
    account.set_model_enabled("gpt-6-luna", false).unwrap();
    let cached = member(account, "gpt-6-luna");
    assert!(!cached.enabled);
    assert!(!selectable_ids(account).contains(&"gpt-6-luna".to_string()));
    assert!(
        account
            .selectable_catalog(None)
            .unwrap()
            .iter()
            .any(|entry| entry.model.spec.metadata.model_id == "gpt-6-astra")
    );

    // 目录 overlay 更新同样不复活禁用成员。
    let inventory = account.effective_models(None).unwrap();
    account.set_model_catalog_overlay(inventory).unwrap();
    assert!(!selectable_ids(account).contains(&"gpt-6-luna".to_string()));

    // 即使开启时与自动默认相同，也保存意图，后续成功空名单不能把它关闭。
    account.set_model_enabled("gpt-6-astra", true).unwrap();
    account.set_model_catalog_overlay(Vec::new()).unwrap();
    config.reconcile_model_catalog().unwrap();
    let account = config.accounts.values_mut().next().unwrap();
    assert!(member(account, "gpt-6-astra").enabled);
    assert!(!member(account, "gpt-6-luna").enabled);
    assert!(!member(account, "gpt-6-sol").enabled);
    account.set_model_enabled("gpt-6-astra", false).unwrap();
    assert!(selectable_ids(account).is_empty());
}

/// 显式开启不修复未知上下文，撤下的线上独有成员也不能靠覆盖变成库存。
#[test]
fn models_with_unknown_context_are_selectable_until_withdrawn() {
    let mut account = openai_account();
    let mut online = CatalogModel::compatible("online-unknown-context");
    online.spec.metadata.context_window = None;
    online.spec.metadata.max_context_window = None;
    online
        .spec
        .binding
        .set_transport(pl_model::model::ModelTransportProfile::responses_websocket());
    account
        .set_model_catalog_overlay(vec![online.clone()])
        .unwrap();
    account
        .set_model_enabled(&online.spec.metadata.model_id, true)
        .unwrap();
    assert!(member(&account, &online.spec.metadata.model_id).enabled);
    assert!(selectable_ids(&account).contains(&online.spec.metadata.model_id));
    account.set_model_catalog_overlay(Vec::new()).unwrap();
    assert!(
        account
            .effective_catalog(None)
            .unwrap()
            .iter()
            .all(|entry| entry.model.spec.metadata.model_id != online.spec.metadata.model_id)
    );
    assert!(
        account
            .set_model_enabled(&online.spec.metadata.model_id, true)
            .is_err()
    );
    assert!(
        account
            .model_selection_guide(&online.spec.metadata.model_id)
            .unwrap()
            .is_none()
    );
    account
        .set_model_catalog_overlay(vec![online.clone()])
        .unwrap();
    assert!(member(&account, &online.spec.metadata.model_id).enabled);
    assert_eq!(
        member(&account, &online.spec.metadata.model_id).origin,
        pl_model::config::AccountModelOrigin::Online
    );
}

/// 计费类别来自明确模板与 canonical endpoint，与金额统计开关独立。
#[test]
fn billing_kind_follows_template_and_canonical_endpoint() {
    let registry = builtin_account_catalog().unwrap();
    let template = |id: &str| {
        registry
            .templates
            .iter()
            .find(|template| template.id.as_str() == id)
            .unwrap()
            .account
            .clone()
    };

    let coding_plan = template("zhipu-coding-plan");
    // 模板身份只参与推导，不把类别写死进配置。
    assert_eq!(coding_plan.billing_policy, None);
    assert_eq!(
        coding_plan.billing_kind().unwrap(),
        BillingKind::Subscription
    );

    // 自定义兼容入口既不是订阅也不是已知按量计价。
    let compatible = template("openai-compatible");
    assert_eq!(compatible.billing_kind().unwrap(), BillingKind::Unknown);

    // 推导只认模板自身的 canonical endpoint。
    assert_eq!(
        coding_plan.inferred_billing_kind().unwrap(),
        BillingKind::Subscription
    );
    let mut moved = coding_plan.clone();
    moved.base_url = "https://example.test/v1".into();
    assert_eq!(moved.inferred_billing_kind().unwrap(), BillingKind::Unknown);

    // 同一模板 + 非 canonical endpoint：生效类别是未知，不会被模板写成订阅。
    let proxied = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::glm::coding_plan_endpoint(Some(
            "https://example.test/v1".into(),
        )),
        ModelCatalogId::new("zhipu-responses").unwrap(),
        Vec::new(),
    )
    .with_template(pl_model::config::AccountTemplateId::new("zhipu-coding-plan").unwrap());
    assert_eq!(proxied.billing_policy, None);
    assert_eq!(proxied.billing_kind().unwrap(), BillingKind::Unknown);
    assert_eq!(
        proxied.inferred_billing_kind().unwrap(),
        BillingKind::Unknown
    );

    // 用户显式选择独立保留，即使与推导结果不同。
    let mut explicit = coding_plan.clone();
    explicit.billing_policy = Some(pl_model::model::BillingPolicy::Metered {
        tariff: pl_model::model::AccountTariff::Unknown,
    });
    assert_eq!(explicit.billing_kind().unwrap(), BillingKind::Metered);
    assert_eq!(
        explicit.inferred_billing_kind().unwrap(),
        BillingKind::Subscription
    );
    explicit.billing_policy = Some(pl_model::model::BillingPolicy::NoCharge);
    explicit.base_url = "https://example.test/no-charge".into();
    assert_eq!(explicit.billing_kind().unwrap(), BillingKind::NoCharge);
    assert_eq!(
        explicit.inferred_billing_kind().unwrap(),
        BillingKind::Unknown
    );
    explicit.billing_policy = None;
    assert_eq!(explicit.billing_kind().unwrap(), BillingKind::Unknown);

    let custom = openai_account();
    assert_eq!(custom.billing_policy, None);
    assert_eq!(custom.billing_kind().unwrap(), BillingKind::Unknown);
    assert_eq!(
        custom.inferred_billing_kind().unwrap(),
        BillingKind::Unknown
    );
}

#[test]
fn chatgpt_billing_override_survives_reload_and_authentication_changes() {
    use pl_model::config::AccountAuthenticationMethod;
    use pl_model::model::{BillingPolicy, OveragePolicy};

    let mut account = openai_account();
    account.authentication = AccountAuthenticationMethod::ChatGpt;
    let automatic = BillingPolicy::Subscription {
        overage: OveragePolicy::Unknown,
    };
    assert_eq!(account.billing_policy().unwrap(), automatic);
    for policy in [BillingPolicy::Unknown, BillingPolicy::NoCharge] {
        account.billing_policy = Some(policy.clone());
        let encoded = serde_json::to_vec(&account).unwrap();
        let mut reopened: AccountConfig = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(reopened.billing_policy().unwrap(), policy);
        assert_eq!(reopened.billing_policy, Some(policy.clone()));
        reopened.authentication = AccountAuthenticationMethod::ApiKey;
        reopened.base_url = "https://gateway.example/v1".into();
        assert_eq!(reopened.billing_policy().unwrap(), policy);
        reopened.authentication = AccountAuthenticationMethod::ChatGpt;
        assert_eq!(reopened.billing_policy().unwrap(), policy);
        reopened.billing_policy = None;
        assert_eq!(reopened.billing_policy().unwrap(), automatic);
    }
}

/// 计费意图只改变请求冻结策略，不改写参考价或历史账单。
#[test]
fn billing_kind_freezes_accounting_without_erasing_reference_prices() {
    use pl_model::model::{
        AccountTariff, BillingPolicy, ChargeEvidence, CostValue, UsageReport, account_usage,
    };
    let mut account = openai_account();
    account.billing_policy = Some(BillingPolicy::NoCharge);
    let account_id = AccountId::new("billing").unwrap();
    let role = AgentRoleId::new("executor").unwrap();
    let selector = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: "gpt-6-luna".into(),
        effort: None,
    };
    let mut config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into(),
        routes: [(role.clone(), selector.clone())].into(),
    };
    let frozen = config.resolve_route(role.clone(), &selector).unwrap();
    let usage = UsageReport {
        input_tokens: Some(1_000),
        output_tokens: Some(100),
        cache_read_tokens: Some(400),
        cache_write_tokens: Some(0),
        reasoning_tokens: Some(50),
        total_tokens: Some(1_100),
    };
    let original = account_usage(
        usage.clone(),
        &frozen.billing_context,
        &ChargeEvidence::None,
    );
    assert!(matches!(
        original.costs.standard.value,
        CostValue::Known { .. }
    ));
    assert!(matches!(
        original.costs.actual.value,
        CostValue::Zero {
            reason: pl_model::model::ZeroCostReason::NoCharge,
            ..
        }
    ));
    for policy in [
        BillingPolicy::Subscription {
            overage: pl_model::model::OveragePolicy::Unknown,
        },
        BillingPolicy::Metered {
            tariff: AccountTariff::Standard,
        },
        BillingPolicy::Unknown,
    ] {
        config.accounts.get_mut(&account_id).unwrap().billing_policy = Some(policy.clone());
        let current = config.resolve_route(role.clone(), &selector).unwrap();
        let changed = account_usage(
            usage.clone(),
            &current.billing_context,
            &ChargeEvidence::None,
        );
        assert_eq!(changed.costs.standard, original.costs.standard);
        assert_ne!(changed.costs.actual, original.costs.actual);
        assert_eq!(current.billing_context.billing_policy, policy);
        assert_eq!(
            account_usage(
                usage.clone(),
                &frozen.billing_context,
                &ChargeEvidence::None
            ),
            original
        );
    }
    let mut detached_catalog = frozen.model.clone();
    detached_catalog.rates.standard_tariffs = Vec::new();
    assert_eq!(
        account_usage(
            usage.clone(),
            &frozen.billing_context,
            &ChargeEvidence::None
        ),
        original
    );
    let missing = account_usage(
        UsageReport::default(),
        &frozen.billing_context,
        &ChargeEvidence::None,
    );
    assert!(matches!(
        missing.costs.standard.value,
        CostValue::Unknown { .. }
    ));
    assert_eq!(missing.costs.actual.value, original.costs.actual.value);
}

/// 选模资料不能跨目录补写，共享目录显式指向同一份资料。
#[test]
fn selection_guides_require_catalog_membership_and_explicit_sharing() {
    assert!(bundled_selection_guide("deepseek", "gpt-6-luna").is_none());
    assert!(bundled_selection_guide("openai", "mimo-v2.5-pro").is_none());

    // 同一供应商的多套目录显式共享资料。
    let shared = bundled_selection_guide("zhipu", "glm-5.3").expect("shared guide");
    assert_eq!(
        bundled_selection_guide("zhipu-responses", "glm-5.3"),
        Some(shared)
    );
}

/// 账号只在「自己的绑定目录 + 当前非手工成员」上取资料。
///
/// 撤下、手工同 ID 覆盖、显式自定义目录都必须是 `None`；目录读取失败必须上报错误，
/// 不能被伪装成「没有资料」。
#[test]
fn account_selection_guide_requires_exact_bound_member() {
    let account = openai_account();
    let guide = account
        .model_selection_guide("gpt-6-astra")
        .unwrap()
        .expect("bundled guide");
    assert_eq!(
        guide,
        bundled_selection_guide("openai", "gpt-6-astra").unwrap()
    );
    // 其他目录的 model_id 不在本账号目录里，不回落到系统目录。
    assert!(account.model_selection_guide("glm-5.3").unwrap().is_none());

    // 在线目录遗漏内置成员：默认启用及内置资料都保留。
    let mut withdrawn = openai_account();
    let inventory = withdrawn.effective_models(None).unwrap();
    withdrawn
        .set_model_catalog_overlay(
            inventory
                .iter()
                .filter(|model| model.spec.metadata.model_id != "gpt-6-luna")
                .cloned()
                .collect(),
        )
        .unwrap();
    assert!(
        withdrawn
            .model_selection_guide("gpt-6-luna")
            .unwrap()
            .is_some()
    );

    // 同 ID 的手工覆盖仍然匹配账号绑定的内置目录。
    let mut manual = inventory
        .iter()
        .find(|model| model.spec.metadata.model_id == "gpt-6-astra")
        .unwrap()
        .clone();
    manual.spec.metadata.display_name = "Astra (local proxy)".into();
    let overridden = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(None),
        ModelCatalogId::new("openai").unwrap(),
        vec![manual],
    );
    assert_eq!(
        member(&overridden, "gpt-6-astra").origin,
        pl_model::config::AccountModelOrigin::Manual
    );
    assert!(
        overridden
            .model_selection_guide("gpt-6-astra")
            .unwrap()
            .is_some()
    );

    // 显式自定义目录没有内置资料。
    let explicit = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(None),
        account.effective_models(None).unwrap(),
    );
    assert!(
        explicit
            .model_selection_guide("gpt-6-astra")
            .unwrap()
            .is_none()
    );

    // 目录读取失败上报错误，而不是返回 None。
    let mut broken = inventory
        .iter()
        .find(|model| model.spec.metadata.model_id == "gpt-6-astra")
        .unwrap()
        .clone();
    broken.spec.binding.supported_connection_modes.clear();
    let broken = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(None),
        ModelCatalogId::new("openai").unwrap(),
        vec![broken],
    );
    assert!(broken.model_selection_guide("gpt-6-astra").is_err());
}

/// 分数必须绑定指标版本；没有版本时只能不保留分数。
#[test]
fn selection_guide_rejects_unscoped_scores() {
    let guide = ModelSelectionGuide {
        summary: "scoped score fixture",
        task_suitability: &[pl_model::model::AgentTaskCategory::Coding],
        limitations: &[],
        sources: &[ModelSelectionSource {
            kind: ModelSelectionSourceKind::Benchmark,
            url: "https://example.test/benchmark",
            verified_at: 1_792_627_200,
            measurement: Some(pl_model::model::ModelSelectionMeasurement {
                model: "fixture",
                effort: Some("max"),
                metric: "Artificial Analysis Intelligence Index",
                metric_version: None,
                score: Some(99.0),
            }),
        }],
    };
    assert_eq!(
        guide.validate(),
        Err(pl_model::model::ModelSelectionGuideError::MissingMetricVersion)
    );
}

/// 资料转换保留测量条件、来源顺序和缺失状态，不绑定内置模型文案与分数。
#[test]
fn selection_guide_projection_keeps_measurement_conditions() {
    use pl_model::config::{
        ModelSelectionGuideDto, ModelSelectionMeasurementDto, ModelSelectionSourceDto,
        ModelSelectionSourceKindDto,
    };
    use pl_model::model::AgentTaskCategory;
    use pl_model::model::ModelSelectionMeasurement;

    let guide = ModelSelectionGuide {
        summary: "Synthetic guide",
        task_suitability: &[AgentTaskCategory::Coding],
        limitations: &["Synthetic limitation"],
        sources: &[
            ModelSelectionSource {
                kind: ModelSelectionSourceKind::Benchmark,
                url: "https://example.test/benchmark",
                verified_at: 17,
                measurement: Some(ModelSelectionMeasurement {
                    model: "measured-model-v1",
                    effort: Some("low"),
                    metric: "Synthetic metric",
                    metric_version: Some("v1"),
                    score: Some(12.5),
                }),
            },
            ModelSelectionSource {
                kind: ModelSelectionSourceKind::Official,
                url: "https://example.test/official",
                verified_at: 19,
                measurement: None,
            },
        ],
    };
    assert_eq!(
        selection_guide_descriptor(&guide),
        ModelSelectionGuideDto {
            summary: "Synthetic guide".into(),
            task_suitability: vec![AgentTaskCategory::Coding],
            limitations: vec!["Synthetic limitation".into()],
            sources: vec![
                ModelSelectionSourceDto {
                    kind: ModelSelectionSourceKindDto::Benchmark,
                    url: "https://example.test/benchmark".into(),
                    verified_at: 17,
                    measurement: Some(ModelSelectionMeasurementDto {
                        model: "measured-model-v1".into(),
                        effort: Some("low".into()),
                        metric: "Synthetic metric".into(),
                        metric_version: Some("v1".into()),
                        score: Some(12.5),
                    }),
                },
                ModelSelectionSourceDto {
                    kind: ModelSelectionSourceKindDto::Official,
                    url: "https://example.test/official".into(),
                    verified_at: 19,
                    measurement: None,
                },
            ],
        }
    );
}

#[test]
fn luna_catalog_quotes_preserve_decimal_rate_precision() {
    let account = openai_account();
    for (model, output, cache) in [
        ("gpt-6-luna", ["0.5", "0.75"], ["0.01", "0.02"]),
        ("gpt-5.6-luna", ["1.2", "1.8"], ["0.02", "0.04"]),
    ] {
        let descriptor = model_descriptor(&member(&account, model));
        let price =
            serde_json::to_value(descriptor.standard_pricing.into_iter().next().unwrap()).unwrap();
        assert_eq!(price["tiers"].as_array().unwrap().len(), 2);
        for index in 0..2 {
            assert_eq!(price["tiers"][index]["outputPerMtok"], output[index]);
            assert_eq!(price["tiers"][index]["cacheReadPerMtok"], cache[index]);
        }
    }
}

#[test]
fn discovered_account_prices_never_become_official_and_aliases_are_not_guessed() {
    use pl_model::model::*;
    let mut account = openai_account();
    let expected = member(&account, "gpt-6-luna")
        .model
        .rates
        .standard_tariffs
        .into_iter()
        .next()
        .unwrap();
    let mut discovered = CatalogModel::compatible("gpt-6-luna");
    discovered
        .spec
        .binding
        .set_transport(account.discovery_profile().unwrap().unwrap().transport);
    discovered.rates.pricing = ModelPricing::rates(
        Currency::new("USD").unwrap(),
        vec![TokenPriceTier::flat(
            Decimal::ZERO,
            Decimal::ONE,
            None,
            None,
        )],
    );
    discovered.rates.account_pricing_source = Some(TariffSource {
        kind: TariffSourceKind::ProviderDiscovery,
        reference: "https://reseller.test/models".into(),
        verified_at: 10,
        service_tier: None,
        version: None,
        effective_from: None,
        effective_until: None,
    });
    let mut alias = discovered.clone();
    alias.spec.metadata.model_id = "gpt-6-luna-alias".into();
    account
        .set_model_catalog_overlay(vec![discovered.clone(), alias])
        .unwrap();
    let known = member(&account, "gpt-6-luna");
    assert_eq!(known.model.rates.standard_tariffs.first(), Some(&expected));
    let view = model_descriptor(&known);
    assert_eq!(
        view.standard_pricing.into_iter().next().unwrap().source,
        expected.source.reference
    );
    assert_eq!(
        view.account_pricing.unwrap().source,
        "https://reseller.test/models"
    );
    assert!(
        member(&account, "gpt-6-luna-alias")
            .model
            .rates
            .standard_tariffs
            .is_empty()
    );

    let mut other_vendor = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::deepseek::endpoint(None),
        ModelCatalogId::new("deepseek").unwrap(),
        Vec::new(),
    );
    discovered
        .spec
        .binding
        .set_transport(other_vendor.discovery_profile().unwrap().unwrap().transport);
    other_vendor
        .set_model_catalog_overlay(vec![discovered])
        .unwrap();
    assert!(
        member(&other_vendor, "gpt-6-luna")
            .model
            .rates
            .standard_tariffs
            .is_empty()
    );

    // Explicit Unknown is not overridden by a discovery candidate.
    account.billing_policy = Some(BillingPolicy::Unknown);
    assert_eq!(
        account.model_billing_policy(&known.model).unwrap(),
        BillingPolicy::Unknown
    );
    account.billing_policy = Some(BillingPolicy::Metered {
        tariff: AccountTariff::Unknown,
    });
    assert!(matches!(
        account.model_billing_policy(&known.model).unwrap(),
        BillingPolicy::Metered {
            tariff: AccountTariff::Custom(_)
        }
    ));
    account.billing_policy = Some(BillingPolicy::Metered {
        tariff: AccountTariff::Standard,
    });
    assert_eq!(
        account.model_billing_policy(&known.model).unwrap(),
        BillingPolicy::Metered {
            tariff: AccountTariff::Standard
        }
    );

    let mut encoded = serde_json::to_value(&account).unwrap();
    encoded["billing_kind"] = serde_json::json!("noCharge");
    assert!(serde_json::from_value::<AccountConfig>(encoded).is_err());
}

#[test]
fn official_catalogs_keep_vendor_identity_sources_and_exact_rates_separate() {
    let catalog = builtin_account_catalog().unwrap();
    let mut providers = std::collections::BTreeSet::new();
    let mut tariffs = 0;
    for template in catalog.templates {
        let account = template.account;
        for entry in account.effective_catalog(None).unwrap() {
            let model = entry.model;
            for tariff in model.rates.standard_tariffs {
                tariffs += 1;
                providers.insert(tariff.model_identity.provider_id().to_owned());
                assert_eq!(
                    tariff.model_identity.model_id(),
                    model.spec.metadata.model_id
                );
                assert_eq!(
                    tariff.source.kind,
                    pl_model::model::TariffSourceKind::Official
                );
                assert!(tariff.source.reference.starts_with("https://"));
                assert!(tariff.source.verified_at > 0);
                tariff.pricing.validate().unwrap();
                let encoded = serde_json::to_value(&tariff.pricing).unwrap();
                for tier in encoded["tiers"].as_array().unwrap() {
                    assert!(tier["inputPerMtok"].is_string());
                    assert!(tier["outputPerMtok"].is_string());
                }
            }
            assert_eq!(model.rates.pricing, pl_model::model::ModelPricing::Unknown);
            assert!(model.rates.account_pricing_source.is_none());
        }
    }
    assert!(tariffs > 0);
    assert_eq!(
        providers,
        ["openai", "google", "deepseek", "xai", "zhipu", "minimax"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
}
