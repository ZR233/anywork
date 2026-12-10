use pl_model::config::AccountId;
use pl_model::protocol::discovery::{ModelCatalogQuery, ModelCatalogQueryCache};
use tokio_util::sync::CancellationToken;

pub(super) use pl_studio_config::model_catalog::{Observation, SuccessCache};

pub(crate) struct CatalogProbe {
    pub account: AccountId,
    pub generation: u64,
    pub query: ModelCatalogQuery,
    pub previous: Option<ModelCatalogQueryCache>,
    pub cancellation: CancellationToken,
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    use crate::config::{ConfigRuntime, ConfigStore};
    use pl_model::{
        config::ModelCatalogId,
        model::{ModelMetadataField, ModelObservation, ModelTransportProfile},
        protocol::discovery::ModelCatalogQueryResult,
    };

    fn bundled_account() -> AccountConfig {
        AccountConfig::from_bundled_catalog(
            pl_model::protocol::providers::openai::endpoint(None),
            ModelCatalogId::new("openai").unwrap(),
            vec![],
        )
    }

    #[test]
    fn same_endpoint_accounts_keep_cached_models_and_enablement_separate() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let first_id = AccountId::new("first").unwrap();
        let second_id = AccountId::new("second").unwrap();
        let third_id = AccountId::new("uncached-same-credential").unwrap();
        let mut first = bundled_account();
        first.bearer_token = Some("first-synthetic-token".into());
        let mut second = first.clone();
        second.bearer_token = Some("second-synthetic-token".into());
        second.set_model_enabled("gpt-6-luna", false).unwrap();
        let mut config = StudioConfig::default_config().unwrap();
        config.models.accounts.extend([
            (first_id.clone(), first.clone()),
            (second_id.clone(), second.clone()),
            (third_id.clone(), first.clone()),
        ]);
        for (id, account, title, context, exclusive) in [
            (&first_id, &first, "First account", 4096, "first-only"),
            (&second_id, &second, "Second account", 8192, "second-only"),
        ] {
            let query = ModelCatalogQuery::for_account(account).unwrap();
            let mut shared = observed_model();
            shared.base.slug = "gpt-6-luna".into();
            shared.base.display_name = title.into();
            shared.base.context_window = Some(context);
            shared
                .observation
                .as_mut()
                .unwrap()
                .declare(ModelMetadataField::DisplayName);
            let mut own = observed_model();
            own.base.slug = exclusive.into();
            SuccessCache::new(id, query.identity(), None, vec![shared, own], 123)
                .persist(&paths, id, query.identity())
                .unwrap();
        }
        let observations = reconcile(&paths, &config, &BTreeMap::new(), 1).unwrap();
        assert!(
            observations[&third_id].cache.is_none(),
            "another account with identical credentials must not inherit the cache"
        );
        let effective = effective(&config, &observations).unwrap();
        for (id, title, context, enabled, own, foreign) in [
            (
                &first_id,
                "First account",
                4096,
                true,
                "first-only",
                "second-only",
            ),
            (
                &second_id,
                "Second account",
                8192,
                false,
                "second-only",
                "first-only",
            ),
        ] {
            let catalog = effective.models.accounts[id]
                .effective_catalog(None)
                .unwrap();
            let shared = catalog
                .iter()
                .find(|entry| entry.model.base.slug == "gpt-6-luna")
                .unwrap();
            assert_eq!(shared.model.base.display_name, title);
            assert_eq!(shared.model.base.context_window, Some(context));
            assert_eq!(shared.enabled, enabled);
            assert!(catalog.iter().any(|entry| entry.model.base.slug == own));
            assert!(!catalog.iter().any(|entry| entry.model.base.slug == foreign));
        }
        config
            .models
            .accounts
            .get_mut(&first_id)
            .unwrap()
            .bearer_token = Some("replaced-synthetic-token".into());
        let changed = reconcile(&paths, &config, &observations, 2).unwrap();
        assert!(
            changed[&first_id].cache.is_none(),
            "credential changes must retire that account's old observation"
        );
        assert_eq!(
            changed[&second_id].cache.as_ref().unwrap().models[0]
                .base
                .display_name,
            "Second account"
        );
    }

    fn observed_model() -> ModelDefinition {
        let mut model = ModelDefinition::compatible("exact-observed-id");
        model.base.display_name = "Observed display name".into();
        model.base.description = Some("catalog description".into());
        model.base.context_window = Some(200_000);
        model.base.max_context_window = Some(200_000);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_websocket());
        let mut observation = ModelObservation::default();
        observation.declare(ModelMetadataField::ContextWindow);
        observation.commit(7);
        model.observation = Some(observation);
        model
    }

    /// 复现版本 70b0137b 写出的旧文件：v1 查询身份目录、无厂商协议与验证来源字段。
    fn write_legacy_v1_snapshot(
        paths: &ConfigPaths,
        id: &AccountId,
        account: &AccountConfig,
        schema: u64,
        checked_at: i64,
    ) -> (ModelCatalogQuery, Vec<u8>) {
        let query = ModelCatalogQuery::for_account(account).unwrap();
        let cache = SuccessCache::new(
            id,
            query.legacy_v1_identity_for_migration(),
            Some("\"legacy-etag\"".into()),
            vec![observed_model()],
            123,
        );
        let mut value = serde_json::to_value(&cache).unwrap();
        value["models"][0] = serde_json::to_value(
            crate::config::document_migration::historical_model(&cache.models[0]),
        )
        .unwrap();
        value.as_object_mut().unwrap().remove("verification");
        value["checkedAt"] = checked_at.into();
        value["schema"] = schema.into();
        if schema == 1 {
            let object = value["models"][0].as_object_mut().unwrap();
            let model_id = object.remove("model_id").unwrap();
            object.insert("slug".into(), model_id);
            object.remove("observation");
            value["normalizationRevision"] = 1.into();
        }
        let bytes = serde_json::to_vec(&value).unwrap();
        let path = cache_path(paths, id, query.legacy_v1_identity_for_migration());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &bytes).unwrap();
        (query, bytes)
    }

    fn legacy_source_path(
        paths: &ConfigPaths,
        id: &AccountId,
        query: &ModelCatalogQuery,
    ) -> PathBuf {
        cache_path(paths, id, query.legacy_v1_identity_for_migration())
    }

    fn claim_value(
        paths: &ConfigPaths,
        id: &AccountId,
        query: &ModelCatalogQuery,
    ) -> serde_json::Value {
        serde_json::from_slice(
            &fs::read(legacy_source_path(paths, id, query).with_file_name(CLAIM_FILE)).unwrap(),
        )
        .unwrap()
    }

    fn legacy_cache(
        paths: &ConfigPaths,
        conflict: bool,
    ) -> (AccountId, AccountConfig, String, Vec<u8>) {
        let id = AccountId::new("migration-instance").unwrap();
        let account = AccountConfig::from_bundled_catalog(
            pl_model::protocol::providers::openai::endpoint(None),
            ModelCatalogId::new("openai").unwrap(),
            vec![],
        );
        let identity = ModelCatalogQuery::for_account(&account)
            .unwrap()
            .identity()
            .to_owned();
        let mut model = ModelDefinition::compatible("exact-Unchanged-ID");
        model.base.display_name = model.base.slug.clone();
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_websocket());
        let cache = SuccessCache::new(&id, &identity, Some("\"legacy\"".into()), vec![model], 123);
        let mut value = serde_json::to_value(&cache).unwrap();
        value["models"][0] = serde_json::to_value(
            crate::config::document_migration::historical_model(&cache.models[0]),
        )
        .unwrap();
        value["schema"] = 1.into();
        value["normalizationRevision"] = 1.into();
        let object = value["models"][0].as_object_mut().unwrap();
        object.get_mut("capabilities").unwrap()["tools"]["parallel_tool_calls"] = true.into();
        let model_id = object.remove("model_id").unwrap();
        object.insert("slug".into(), model_id);
        if conflict {
            object.insert("model_id".into(), "different-id".into());
        }
        let bytes = serde_json::to_vec(&value).unwrap();
        let path = cache_path(paths, &id, &identity);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &bytes).unwrap();
        (id, account, identity, bytes)
    }

    #[test]
    fn old_cache_migrates_atomically_keeps_snapshot_and_forces_a_body_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let (id, mut account, identity, _) = legacy_cache(&paths, false);
        let cache = read_cache(&paths, &id, &identity, &account)
            .unwrap()
            .unwrap();
        assert_eq!(cache.models[0].base.slug, "exact-Unchanged-ID");
        assert_eq!(
            cache.models[0].base.supports_parallel_tool_calls,
            Some(true)
        );
        assert!(
            serde_json::json!(cache.models[0])
                .pointer("/extra/capabilities/tools/parallel_tool_calls")
                .is_none()
        );
        assert!(cache.models[0].observation.is_none());
        assert_eq!(cache.query_etag(), None);
        assert_eq!(cache.success_at, 123);
        account
            .set_model_catalog_overlay(cache.models.clone())
            .unwrap();
        assert_eq!(
            account
                .effective_models(None)
                .unwrap()
                .into_iter()
                .find(|model| model.base.slug == "exact-Unchanged-ID")
                .unwrap(),
            cache.models[0]
        );
        let persisted = fs::read(cache_path(&paths, &id, &identity)).unwrap();
        let again = read_cache(&paths, &id, &identity, &account)
            .unwrap()
            .unwrap();
        assert_eq!(again.models, cache.models);
        assert_eq!(
            fs::read(cache_path(&paths, &id, &identity)).unwrap(),
            persisted
        );
        assert_eq!(again.query_etag(), None);
        let mut previous_normalization = cache.clone();
        previous_normalization.normalization_revision = NORMALIZATION_REVISION - 1;
        previous_normalization
            .persist(&paths, &id, &identity)
            .unwrap();
        let previous = read_cache(&paths, &id, &identity, &account)
            .unwrap()
            .unwrap();
        assert_eq!(previous.models, cache.models);
        assert_eq!(previous.query_etag(), None);
        let current = SuccessCache::new(
            &id,
            &identity,
            Some("\"current\"".into()),
            previous.models,
            124,
        );
        current.persist(&paths, &id, &identity).unwrap();
        let reloaded = read_cache(&paths, &id, &identity, &account)
            .unwrap()
            .unwrap();
        assert_eq!(reloaded.query_etag(), Some("\"current\""));
    }

    #[test]
    fn conflicting_cached_ids_keep_original_bytes() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let (id, account, identity, original) = legacy_cache(&paths, true);
        assert!(matches!(
            read_cache(&paths, &id, &identity, &account),
            Err(CacheWarning::Declaration)
        ));
        assert_eq!(
            fs::read(cache_path(&paths, &id, &identity)).unwrap(),
            original
        );
    }

    #[test]
    fn migrated_sequence_never_reuses_order_after_sources_disappear() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        assert_eq!(next_observation_order(&paths, 17).unwrap(), 18);
        assert_eq!(next_observation_order(&paths, 0).unwrap(), 19);
        let path = paths.model_catalogs_dir().join("sequence.json");
        fs::write(&path, b"broken").unwrap();
        assert!(next_observation_order(&paths, 0).is_err());
        assert_eq!(fs::read(path).unwrap(), b"broken");
    }

    #[test]
    fn legacy_v1_snapshot_is_adopted_once_without_touching_source_bytes() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("legacy-instance").unwrap();
        let account = bundled_account();
        let (query, original) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);

        let cache = import_legacy_cache(&paths, &id, &query, &account)
            .unwrap()
            .unwrap();
        assert_eq!(cache.verification, CacheVerification::LegacyMigrated);
        assert!(!cache.is_verified());
        assert_eq!(cache.models, vec![observed_model()], "成员与元数据保真");
        assert_eq!((cache.success_at, cache.checked_at), (123, 456));
        assert_eq!(cache.query_etag(), None, "旧快照的 ETag 不能用于条件请求");
        assert_eq!(
            fs::read(legacy_source_path(&paths, &id, &query)).unwrap(),
            original,
            "原文件字节保持"
        );

        let target_path = cache_path(&paths, &id, query.identity());
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&target_path).unwrap()).unwrap();
        assert_eq!(persisted["schema"], CACHE_SCHEMA);
        assert_eq!(persisted["verification"], "legacyMigrated");
        assert_eq!(persisted["successAt"], 123);
        assert_eq!(persisted["checkedAt"], 456);

        let claim = claim_value(&paths, &id, &query);
        assert_eq!(claim["version"], CLAIM_VERSION);
        assert_eq!(claim["targetIdentity"], query.identity());
        assert_eq!(claim["phase"], "complete");
        assert_eq!(
            claim["sourceIdentity"],
            full_identity(&id, query.legacy_v1_identity_for_migration())
        );

        // 当前身份已有成功文件：正常读取只消费它，不再回看 v1。
        let read = read_cache(&paths, &id, query.identity(), &account)
            .unwrap()
            .unwrap();
        assert_eq!(read.models, cache.models);
        assert!(!read.is_verified());
        assert_eq!(read.success_at, 123);
    }

    #[test]
    fn protocol_switch_changes_generation_without_reimporting_the_claimed_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("kind-switch").unwrap();
        let account = bundled_account();
        let (query, _) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);
        let mut config = StudioConfig::default_config().unwrap();
        config.models.accounts.insert(id.clone(), account.clone());

        let first = reconcile(&paths, &config, &BTreeMap::new(), 1).unwrap();
        let observation = first.get(&id).unwrap();
        assert_eq!(observation.status.source, Source::Cached);
        assert_eq!(observation.status.last_success_at, Some(123));
        assert!(!observation.cache.as_ref().unwrap().is_verified());

        let mut switched = config.clone();
        switched.models.accounts.get_mut(&id).unwrap().protocol =
            pl_model::protocol::providers::deepseek::ID;
        let second = reconcile(&paths, &switched, &first, 2).unwrap();
        let observation = second.get(&id).unwrap();
        assert_eq!(observation.generation, 2);
        assert!(
            observation.cache.is_none(),
            "旧快照只归一个当前查询身份，切换厂商协议后不再导入"
        );
        assert_eq!(observation.status.source, Source::Default);
        assert_eq!(
            observation.status.cache_warning, None,
            "另一目标不是缓存故障"
        );

        // 切回原协议时当前身份的成功文件仍在，可继续作为展示与失败回退。
        let back = reconcile(&paths, &config, &second, 3).unwrap();
        let observation = back.get(&id).unwrap();
        assert_eq!(observation.generation, 3);
        assert_eq!(observation.status.source, Source::Cached);
        assert!(!observation.cache.as_ref().unwrap().is_verified());
        assert_eq!(
            claim_value(&paths, &id, &query)["targetIdentity"],
            query.identity(),
            "第一次认领的目标保持不变"
        );
    }

    #[test]
    fn interrupted_legacy_import_resumes_for_its_target_only() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("interrupted-instance").unwrap();
        let account = bundled_account();
        let (query, original) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);
        // 目标身份目录的位置被普通文件占用：快照写入在准备阶段之后失败。
        let target_directory = cache_path(&paths, &id, query.identity())
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(target_directory.parent().unwrap()).unwrap();
        fs::write(&target_directory, b"blocked").unwrap();

        assert_eq!(
            import_legacy_cache(&paths, &id, &query, &account).unwrap_err(),
            CacheWarning::Read
        );
        assert_eq!(claim_value(&paths, &id, &query)["phase"], "prepared");
        assert!(!cache_path(&paths, &id, query.identity()).exists());
        assert_eq!(
            fs::read(legacy_source_path(&paths, &id, &query)).unwrap(),
            original
        );

        // 认领先落盘：中断后另一协议身份不会把同一份旧快照导入自己的目录。
        let mut switched = account.clone();
        switched.protocol = pl_model::protocol::providers::deepseek::ID;
        let other = ModelCatalogQuery::for_account(&switched).unwrap();
        assert!(
            import_legacy_cache(&paths, &id, &other, &switched)
                .unwrap()
                .is_none()
        );
        assert!(!cache_path(&paths, &id, other.identity()).exists());

        // 解除故障后同目标续接完成，并且只写它自己的缓存文件。
        fs::remove_file(&target_directory).unwrap();
        let cache = import_legacy_cache(&paths, &id, &query, &account)
            .unwrap()
            .unwrap();
        assert_eq!(cache.verification, CacheVerification::LegacyMigrated);
        assert_eq!(claim_value(&paths, &id, &query)["phase"], "complete");
        assert!(cache_path(&paths, &id, query.identity()).exists());
        assert!(!cache_path(&paths, &id, other.identity()).exists());
        assert_eq!(
            fs::read(legacy_source_path(&paths, &id, &query)).unwrap(),
            original
        );
    }

    #[test]
    fn claim_write_failure_keeps_retryable_state_without_writing_a_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("claim-failure-instance").unwrap();
        let account = bundled_account();
        let (query, original) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);
        // 认领文件的位置被普通目录占用：准备阶段写入失败。
        let claim_path = legacy_source_path(&paths, &id, &query).with_file_name(CLAIM_FILE);
        fs::create_dir_all(&claim_path).unwrap();

        assert_eq!(
            import_legacy_cache(&paths, &id, &query, &account).unwrap_err(),
            CacheWarning::Read
        );
        assert!(
            !cache_path(&paths, &id, query.identity()).exists(),
            "认领失败不写快照"
        );
        assert_eq!(
            fs::read(legacy_source_path(&paths, &id, &query)).unwrap(),
            original
        );

        fs::remove_dir(&claim_path).unwrap();
        let cache = import_legacy_cache(&paths, &id, &query, &account)
            .unwrap()
            .unwrap();
        assert_eq!(cache.verification, CacheVerification::LegacyMigrated);
        assert_eq!(claim_value(&paths, &id, &query)["phase"], "complete");
    }

    #[test]
    fn legacy_source_change_after_claim_is_reported_without_overwrite() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("changed-instance").unwrap();
        let account = bundled_account();
        let (query, _) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);
        import_legacy_cache(&paths, &id, &query, &account)
            .unwrap()
            .unwrap();
        let target_path = cache_path(&paths, &id, query.identity());
        let target_bytes = fs::read(&target_path).unwrap();

        // 认领之后旧文件被外部改写：内容变化不能静默改判已提交快照。
        let (_, rewritten) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 999);
        assert_eq!(
            import_legacy_cache(&paths, &id, &query, &account).unwrap_err(),
            CacheWarning::Identity
        );
        assert_eq!(fs::read(&target_path).unwrap(), target_bytes);
        assert_eq!(
            fs::read(legacy_source_path(&paths, &id, &query)).unwrap(),
            rewritten
        );
        assert_eq!(claim_value(&paths, &id, &query)["phase"], "complete");
    }

    #[test]
    fn schema_one_legacy_snapshot_keeps_last_success_without_unprovable_fields() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("schema-one-instance").unwrap();
        let account = bundled_account();
        let (query, _) = write_legacy_v1_snapshot(&paths, &id, &account, 1, 456);

        let cache = import_legacy_cache(&paths, &id, &query, &account)
            .unwrap()
            .unwrap();
        assert_eq!(cache.models[0].base.slug, "exact-observed-id");
        assert!(
            cache.models[0].observation.is_none(),
            "旧规范化值不能声称字段存在"
        );
        assert_eq!(cache.normalization_revision, 1);
        assert_eq!((cache.success_at, cache.checked_at), (123, 456));
        assert_eq!(cache.query_etag(), None);
        assert_eq!(cache.verification, CacheVerification::LegacyMigrated);
    }

    #[test]
    fn current_identity_schema_two_snapshot_is_upgraded_as_verified() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("current-instance").unwrap();
        let account = bundled_account();
        let query = ModelCatalogQuery::for_account(&account).unwrap();
        let cache = SuccessCache::new(
            &id,
            query.identity(),
            Some("\"current-etag\"".into()),
            vec![observed_model()],
            123,
        );
        let mut value = serde_json::to_value(&cache).unwrap();
        value["models"][0] = serde_json::to_value(
            crate::config::document_migration::historical_model(&cache.models[0]),
        )
        .unwrap();
        value.as_object_mut().unwrap().remove("verification");
        value["schema"] = 2.into();
        let path = cache_path(&paths, &id, query.identity());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let read = read_cache(&paths, &id, query.identity(), &account)
            .unwrap()
            .unwrap();
        assert!(read.is_verified(), "当前身份写出的文件是该查询的验证观察");
        assert_eq!(read.query_etag(), Some("\"current-etag\""));
        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(persisted["schema"], CACHE_SCHEMA);
        assert_eq!(persisted["verification"], "verified");
    }

    #[test]
    fn runtime_probe_never_inherits_a_migrated_snapshot_and_recovers_on_success() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let id = AccountId::new("runtime-instance").unwrap();
        let account = bundled_account();
        let (query, _) = write_legacy_v1_snapshot(&paths, &id, &account, 2, 456);
        let mut config = StudioConfig::default_config().unwrap();
        config.models.accounts.insert(id.clone(), account);
        ConfigStore::new(paths.clone(), crate::config::config_environment())
            .save(&config)
            .unwrap();

        let runtime = ConfigRuntime::initialize_current_for_test(ConfigStore::new(
            paths.clone(),
            crate::config::config_environment(),
        ))
        .unwrap();
        let status = runtime
            .read_catalog()
            .unwrap()
            .catalogs
            .remove(&id)
            .unwrap();
        assert_eq!(status.source, Source::Cached);
        assert_eq!(status.last_success_at, Some(123));
        assert_eq!(status.error, None);

        let probe = runtime
            .begin_model_catalog_probe(
                id.clone(),
                runtime.model_catalog_generation(&id).unwrap(),
                "probe-failure".into(),
            )
            .unwrap()
            .expect("bundled account probes discovery");
        assert!(probe.previous.is_none(), "迁移快照不能作为解码器前次声明");
        let identity = probe.query.identity().to_owned();
        assert_eq!(identity, query.identity(), "探测使用当前查询身份");
        runtime
            .finish_model_catalog_probe(
                probe,
                Err(pl_model::protocol::discovery::ModelCatalogQueryError::Timeout),
            )
            .unwrap();
        let status = runtime
            .read_catalog()
            .unwrap()
            .catalogs
            .remove(&id)
            .unwrap();
        assert_eq!(status.source, Source::Cached, "首次刷新失败保留迁移快照");
        assert_eq!(status.error, Some(CatalogError::Timeout));
        assert_eq!(status.last_success_at, Some(123));
        assert!(
            cache_path(&paths, &id, &identity).exists(),
            "迁移快照仍在当前身份文件中"
        );

        let probe = runtime
            .begin_model_catalog_probe(
                id.clone(),
                runtime.model_catalog_generation(&id).unwrap(),
                "probe-success".into(),
            )
            .unwrap()
            .unwrap();
        assert!(probe.previous.is_none(), "完整响应前不继承旧声明");
        runtime
            .finish_model_catalog_probe(
                probe,
                Ok(ModelCatalogQueryResult::Updated {
                    identity: identity.clone(),
                    etag: Some("\"fresh\"".into()),
                    models: vec![observed_model()],
                }),
            )
            .unwrap();
        let status = runtime
            .read_catalog()
            .unwrap()
            .catalogs
            .remove(&id)
            .unwrap();
        assert_eq!(status.source, Source::Online);
        assert_eq!(status.error, None);

        let probe = runtime
            .begin_model_catalog_probe(
                id.clone(),
                runtime.model_catalog_generation(&id).unwrap(),
                "probe-conditional".into(),
            )
            .unwrap()
            .unwrap();
        let previous = probe
            .previous
            .clone()
            .expect("验证过的快照可作为前次声明与条件请求来源");
        assert_eq!(previous.identity, identity);
        assert_eq!(previous.etag.as_deref(), Some("\"fresh\""));
        runtime
            .finish_model_catalog_probe(
                probe,
                Err(pl_model::protocol::discovery::ModelCatalogQueryError::Timeout),
            )
            .unwrap();
        assert_eq!(
            runtime.read_catalog().unwrap().catalogs[&id].source,
            Source::Online
        );
    }
}
