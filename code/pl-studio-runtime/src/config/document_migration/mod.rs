#[cfg(all(test, feature = "config-document-migration"))]
mod tests {
    use std::path::Path;

    use pl_studio_config::current_document::MainDocumentExt as _;
    use pl_studio_config::current_document::main::{decode_main, main_from_config};
    use pl_studio_migration::config::document_migration::load_main;

    const VERSION_KEY: &str = "schema_version";

    #[test]
    fn schema_34_migrates_simple_and_task_routes_to_auto_preserving_custom_modes() {
        let config = crate::config::StudioConfig::default_config().unwrap();
        let default_route = config.mode_model_routes[&crate::mode::ThreadModeId::auto()].clone();
        let mut raw_v34: toml::Value =
            toml::from_str(&main_from_config(&config).unwrap().encode().unwrap()).unwrap();
        raw_v34[VERSION_KEY] = 34.into();
        crate::config::legacy_bundled_catalogs(&mut raw_v34);
        let routes_table = raw_v34["mode_model_routes"].as_table_mut().unwrap();
        routes_table.remove("mode.auto");
        let mut task_route = toml::Value::try_from(&default_route).unwrap();
        task_route["model_id"] = "preferred-task-model".into();
        routes_table.insert(
            "mode.simple".into(),
            toml::Value::try_from(&default_route).unwrap(),
        );
        routes_table.insert("mode.task".into(), task_route);
        routes_table.insert(
            "mode.custom_review".into(),
            toml::Value::try_from(&default_route).unwrap(),
        );
        let encoded_v34 = toml::to_string(&raw_v34).unwrap();
        let loaded = load_main(Path::new("v34.toml"), &encoded_v34).unwrap();
        assert_eq!(loaded.source_version, 34);
        assert!(loaded.migrated);
        let migrated = loaded
            .document
            .into_config(|| {
                crate::config::system_profile_ids(crate::config::test_builtin_agents().as_ref())
            })
            .unwrap();
        assert_eq!(
            migrated.schema_version,
            crate::config::STUDIO_CONFIG_SCHEMA_VERSION
        );
        assert_eq!(
            migrated.mode_model_routes[&crate::mode::ThreadModeId::auto()].model_id,
            "preferred-task-model"
        );
        assert!(
            migrated
                .mode_model_routes
                .contains_key(&crate::mode::ThreadModeId::new("mode.custom_review").unwrap())
        );
        assert_eq!(migrated.mode_model_routes.len(), 2);
        assert!(
            decode_main(Path::new("v34.toml"), &encoded_v34).is_err(),
            "current admission must not upgrade schema 34"
        );
    }
}
