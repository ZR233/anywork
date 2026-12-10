#[cfg(any(test, feature = "config-document-migration"))]
use super::ConfigPaths;

pub use pl_studio_config::acp_resource::{
    AcpDefinitionDiagnostic, AcpDefinitionEntry, AcpDefinitionError, AcpDefinitionsResource,
    AcpDefinitionsSnapshot,
};

#[cfg(any(test, feature = "config-document-migration"))]
pub(crate) fn scan(paths: &ConfigPaths) -> AcpDefinitionsSnapshot {
    pl_studio_config::acp_resource::scan(&paths.acp_dir(), paths.reads_user_configuration())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        AcpLaunch, AcpServiceDefinition, ConfigRuntime, ConfigRuntimeError, ConfigStore,
    };
    use pl_studio_config::acp::validate_acp_account_id;
    use std::{collections::BTreeMap, fs};

    fn command(id: &str) -> AcpServiceDefinition {
        AcpServiceDefinition {
            billing_policy: None,
            id: id.into(),
            display_name: id.into(),
            enabled: true,
            launch: AcpLaunch::Command {
                command: "synthetic-agent".into(),
                args: vec!["literal $HOME".into()],
            },
            env: BTreeMap::from([("SYNTHETIC_SECRET".into(), "not-for-diagnostics".into())]),
        }
    }

    #[test]
    fn api_errors_keep_categories_and_safe_typed_io_sources() {
        use crate::StudioErrorCode;
        for (error, expected) in [
            (
                AcpDefinitionError::StaleDocument,
                StudioErrorCode::StaleRevision,
            ),
            (
                AcpDefinitionError::StaleConnection,
                StudioErrorCode::StaleRevision,
            ),
            (AcpDefinitionError::Unavailable, StudioErrorCode::NotFound),
            (
                AcpDefinitionError::Invalid("safe validation reason".into()),
                StudioErrorCode::InvalidArgument,
            ),
            (
                AcpDefinitionError::from(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "private-env-sentinel",
                )),
                StudioErrorCode::Storage,
            ),
        ] {
            let error = anyhow::Error::new(ConfigRuntimeError::from(error));
            assert_eq!(
                crate::error_mapping::studio_error_from_anyhow_ref(&error).code,
                expected
            );
            assert!(!format!("{error:#} {error:?}").contains("private-env-sentinel"));
        }
        let error = AcpDefinitionError::from(std::io::Error::from_raw_os_error(13));
        let source = std::error::Error::source(&error).expect("typed IO source retained");
        assert_eq!(
            source
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(13)
        );
    }

    #[test]
    fn queries_are_pure_and_only_explicit_reload_reads_user_directory() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let runtime = ConfigRuntime::initialize_current_for_test(
            ConfigStore::new(
                ConfigPaths::from_config_dir(&home),
                crate::config::test_config_environment(),
            ),
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )
        .unwrap();
        let mut changes = runtime.subscribe_settings();
        let initial = runtime.read_acp_definitions();
        assert!(initial.definitions.is_empty());
        assert!(!home.join("acp").exists());
        // Definitions in workspace/parent trees are never searched.
        fs::create_dir_all(temp.path().join("acp")).unwrap();
        fs::write(
            temp.path().join("acp/ignored.toml"),
            command("ignored").encode().unwrap(),
        )
        .unwrap();
        fs::create_dir_all(home.join("acp")).unwrap();
        fs::write(
            home.join("acp/healthy.toml"),
            command("healthy").encode().unwrap(),
        )
        .unwrap();
        fs::write(home.join("acp/bad.toml"), "schema_version=1\nid='bad'\ncommand='agent'\nenv={ token = [ 'not-for-diagnostics' ] }").unwrap();
        assert_eq!(runtime.read_acp_definitions(), initial);
        assert!(!changes.has_changed().unwrap());
        let published = runtime.reload_acp_definitions().unwrap().acp;
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert_eq!(
            published.definitions.keys().collect::<Vec<_>>(),
            vec!["healthy"]
        );
        assert_eq!(published.diagnostics.len(), 1);
        assert!(!format!("{:?}", published.diagnostics).contains("not-for-diagnostics"));
        runtime.reload_acp_definitions().unwrap();
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn document_cas_connection_identity_and_frozen_admission_are_independent() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = ConfigRuntime::initialize_current_for_test(
            ConfigStore::new(
                ConfigPaths::from_config_dir(temp.path()),
                crate::config::test_config_environment(),
            ),
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )
        .unwrap();
        let first = command("stable");
        let saved = runtime.save_acp_definition(&first, None).unwrap();
        let entry = saved.acp.definitions["stable"].clone();
        let frozen = runtime
            .resolve_acp_definition("stable", entry.connection_revision)
            .unwrap();
        let mut renamed = first.clone();
        renamed.display_name = "Renamed".into();
        let renamed_state = runtime
            .save_acp_definition(&renamed, Some(entry.document_revision))
            .unwrap();
        let renamed_entry = &renamed_state.acp.definitions["stable"];
        assert_eq!(renamed_entry.connection_revision, entry.connection_revision);
        assert_ne!(renamed_entry.document_revision, entry.document_revision);
        // External edits are not silently overwritten even when the published resource is unchanged.
        let path = temp.path().join("acp/stable.toml");
        let external = format!("# external\n{}", renamed.encode().unwrap());
        fs::write(&path, &external).unwrap();
        assert!(matches!(
            runtime.save_acp_definition(&renamed, Some(renamed_entry.document_revision)),
            Err(ConfigRuntimeError::AcpDefinition(
                AcpDefinitionError::StaleDocument
            ))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        let current = runtime.reload_acp_definitions().unwrap();
        let mut changed = renamed;
        changed
            .env
            .insert("SYNTHETIC_SECRET".into(), "new-value".into());
        let next = runtime
            .save_acp_definition(
                &changed,
                Some(current.acp.definitions["stable"].document_revision),
            )
            .unwrap();
        assert_ne!(
            next.acp.definitions["stable"].connection_revision,
            entry.connection_revision
        );
        assert!(matches!(
            runtime.resolve_acp_definition("stable", entry.connection_revision),
            Err(AcpDefinitionError::StaleConnection)
        ));
        assert_eq!(frozen, first);
        let revision = next.acp.definitions["stable"].connection_revision;
        runtime
            .delete_acp_definition("stable", next.acp.definitions["stable"].document_revision)
            .unwrap();
        assert!(runtime.resolve_acp_definition("stable", revision).is_err());
        let readded = runtime.save_acp_definition(&first, None).unwrap();
        assert!(readded.acp.definitions["stable"].connection_revision > revision);
        assert_eq!(frozen, first);
        assert!(
            !fs::read_to_string(path)
                .unwrap()
                .contains("connection_revision")
        );
        assert!(!temp.path().join("config.toml").exists());
    }

    #[test]
    fn duplicate_ids_have_no_precedence_and_do_not_hide_other_services() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(temp.path());
        fs::create_dir_all(paths.acp_dir()).unwrap();
        let healthy = command("healthy").encode().unwrap();
        fs::write(paths.acp_dir().join("healthy.toml"), &healthy).unwrap();
        fs::write(paths.acp_dir().join("conflicting.toml"), &healthy).unwrap();
        fs::write(
            paths.acp_dir().join("independent.toml"),
            command("independent").encode().unwrap(),
        )
        .unwrap();
        let snapshot =
            AcpDefinitionsResource::new(paths.acp_dir(), paths.reads_user_configuration()).read();
        assert!(!snapshot.definitions.contains_key("healthy"));
        assert!(snapshot.definitions.contains_key("independent"));
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|d| d.id.as_deref() == Some("healthy"))
        );
    }

    #[test]
    fn document_shape_is_strict_and_safe() {
        for id in ["", ".", "..", "space id", "../escape", "非ASCII"] {
            assert!(validate_acp_account_id(id).is_err(), "{id}");
        }
        let minimal = "schema_version=1\nid='user.one-2_3'\ncommand='agent'";
        let decoded = AcpServiceDefinition::decode(minimal, "user.one-2_3").unwrap();
        assert!(decoded.enabled);
        assert_eq!(decoded.display_name, decoded.id);
        for extra in [
            "cwd='/secret'",
            "provider='vendor'",
            "models=['secret']",
            "template='antigravity'",
            "schema=999",
        ] {
            let error =
                AcpServiceDefinition::decode(&format!("{minimal}\n{extra}"), "user.one-2_3")
                    .unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        assert!(
            AcpServiceDefinition::decode(
                "schema_version=1\nid='x'\ntemplate='antigravity'\nargs=[]",
                "x"
            )
            .is_err()
        );
        assert!(
            AcpServiceDefinition::decode("schema_version=2\nid='x'\ncommand='agent'", "x").is_err()
        );
        assert!(AcpServiceDefinition::decode("schema_version=1\nid='x'", "x").is_err());
    }

    #[test]
    fn single_document_commands_preserve_unreloaded_definitions_and_diagnostics() {
        for external_change in ["edit", "delete", "corrupt"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = ConfigPaths::from_config_dir(temp.path());
            fs::create_dir_all(paths.acp_dir()).unwrap();
            let b = command("b");
            let b_path = paths.acp_dir().join("b.toml");
            fs::write(&b_path, b.encode().unwrap()).unwrap();
            let diagnostic_path = paths.acp_dir().join("repair-later.toml");
            fs::write(&diagnostic_path, "invalid TOML [").unwrap();
            let runtime = ConfigRuntime::initialize_current_for_test(
                ConfigStore::new(paths.clone(), crate::config::test_config_environment()),
                crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
            )
            .unwrap();
            let original = runtime.read_acp_definitions();
            let b_entry = original.definitions["b"].clone();
            assert_eq!(original.diagnostics.len(), 1);
            let a = command("a");
            let created = runtime.save_acp_definition(&a, None).unwrap();
            let old_a_connection = created.acp.definitions["a"].connection_revision;

            let mut edited_b = b.clone();
            edited_b.env.insert("CHANGED".into(), "external".into());
            match external_change {
                "edit" => fs::write(&b_path, edited_b.encode().unwrap()).unwrap(),
                "delete" => fs::remove_file(&b_path).unwrap(),
                "corrupt" => fs::write(&b_path, "invalid TOML [").unwrap(),
                _ => unreachable!(),
            }
            // Neither new healthy files nor repaired diagnostics may publish as a side
            // effect of a command on A.
            fs::write(
                paths.acp_dir().join("new.toml"),
                command("new").encode().unwrap(),
            )
            .unwrap();
            fs::write(&diagnostic_path, command("repair-later").encode().unwrap()).unwrap();
            let mut renamed_a = a.clone();
            renamed_a.display_name = "Renamed A".into();
            let saved = runtime
                .save_acp_definition(
                    &renamed_a,
                    Some(created.acp.definitions["a"].document_revision),
                )
                .unwrap();
            assert_eq!(
                saved.acp.definitions["a"].connection_revision,
                old_a_connection
            );
            assert_eq!(saved.acp.definitions["b"], b_entry, "{external_change}");
            assert_eq!(saved.acp.diagnostics, original.diagnostics);
            assert!(!saved.acp.definitions.contains_key("new"));
            assert!(!saved.acp.definitions.contains_key("repair-later"));
            assert_eq!(runtime.read_acp_definitions(), saved.acp);
            let deleted = runtime
                .delete_acp_definition("a", saved.acp.definitions["a"].document_revision)
                .unwrap();
            assert_eq!(deleted.acp.definitions["b"], b_entry, "{external_change}");
            assert_eq!(deleted.acp.diagnostics, original.diagnostics);
            assert!(!deleted.acp.definitions.contains_key("new"));
            assert!(!deleted.acp.definitions.contains_key("repair-later"));
            assert!(!deleted.acp.definitions.contains_key("a"));
            assert_eq!(runtime.read_acp_definitions(), deleted.acp);
            let readded = runtime.save_acp_definition(&a, None).unwrap();
            assert!(readded.acp.definitions["a"].connection_revision > old_a_connection);
            assert_eq!(readded.acp.definitions["b"], b_entry, "{external_change}");
            assert_eq!(readded.acp.diagnostics, original.diagnostics);
            let reloaded = runtime.reload_acp_definitions().unwrap().acp;
            assert!(reloaded.diagnostics.is_empty());
            assert!(reloaded.definitions.contains_key("repair-later"));
            let repaired = runtime
                .save_acp_definition(
                    &command("repair-later"),
                    Some(reloaded.definitions["repair-later"].document_revision),
                )
                .unwrap();
            assert_eq!(repaired.acp.definitions["b"], b_entry, "{external_change}");
            assert!(repaired.acp.diagnostics.is_empty());
            assert!(repaired.acp.definitions.contains_key("repair-later"));
            assert!(!repaired.acp.definitions.contains_key("new"));

            let reloaded = runtime.reload_acp_definitions().unwrap();
            assert!(reloaded.acp.definitions.contains_key("new"));
            assert!(reloaded.acp.definitions.contains_key("repair-later"));
            match external_change {
                "edit" => {
                    assert_eq!(reloaded.acp.definitions["b"].definition, edited_b);
                    assert_ne!(
                        reloaded.acp.definitions["b"].connection_revision,
                        b_entry.connection_revision
                    );
                    assert!(reloaded.acp.diagnostics.is_empty());
                }
                "delete" => {
                    assert!(!reloaded.acp.definitions.contains_key("b"));
                    assert!(reloaded.acp.diagnostics.is_empty());
                }
                "corrupt" => {
                    assert!(!reloaded.acp.definitions.contains_key("b"));
                    assert_eq!(reloaded.acp.diagnostics.len(), 1);
                    assert_eq!(reloaded.acp.diagnostics[0].path, b_path);
                }
                _ => unreachable!(),
            }
        }
    }
}
