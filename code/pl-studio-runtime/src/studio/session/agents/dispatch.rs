use super::super::delegation_models::{RoleAccounts, SelectionAccount};
use super::*;

pub(super) enum DispatchTarget<'a> {
    Native,
    External {
        profile: &'a crate::AgentProfile,
        account: &'a str,
    },
}

impl StudioAgentHost {
    pub(super) fn resolve_spawn_role<'a>(
        &'a self,
        request: &mut AgentSpawn,
        one_shot: bool,
    ) -> Result<DispatchTarget<'a>, ControlError> {
        let Some(profile) = self
            .catalog
            .profiles
            .iter()
            .find(|p| p.definition.definition_id == request.profile_id)
        else {
            // Do not ask a later factory snapshot to admit a role missing from this
            // caller's catalog: it could have been enabled after publication.
            return Err(ControlError::service(ThreadAssemblyError::Configuration(
                pl_protocol::PureError::ConfigError(format!(
                    "Agent Profile is not available in this dispatch catalog: {}",
                    request.profile_id
                ))
                .into(),
            )));
        };
        let role = RoleAccounts::for_profile(profile, self.backend_kind())
            .ok_or_else(|| selection_error("selected role is unavailable to this parent"))?;
        let selected = request
            .model_selection
            .as_ref()
            .map(|choice| {
                SelectionAccount::parse(&choice.account_id)
                    .ok_or_else(|| selection_error("invalid modelSelection account"))
            })
            .transpose()?;
        let target = match selected {
            Some(SelectionAccount::Acp(id)) => {
                let (account, _) = role.external(id, &self.automatic_acp).ok_or_else(|| {
                    selection_error(
                        "account is not available for this role in the dispatch catalog",
                    )
                })?;
                DispatchTarget::External { profile, account }
            }
            Some(SelectionAccount::Native(_)) if role.accepts_native() => DispatchTarget::Native,
            Some(_) => {
                return Err(selection_error(
                    "modelSelection account does not support this profile",
                ));
            }
            None => match role {
                RoleAccounts::Native { .. } => DispatchTarget::Native,
                RoleAccounts::Preset(account) => DispatchTarget::External { profile, account },
            },
        };
        let backend = match target {
            DispatchTarget::Native => crate::AgentBackendKind::Native,
            DispatchTarget::External { .. } => crate::AgentBackendKind::Acp,
        };
        let capabilities = self.role_capabilities(profile, backend);
        capabilities
            .validate_fields(request)
            .map_err(selection_error)?;
        if request.handoff.forks_context() && !capabilities.fork {
            return Err(ControlError::service(ThreadAssemblyError::ContextFork(
                "requires a shared-directory role with context sharing",
            )));
        }
        if one_shot && !capabilities.one_shot {
            return Err(selection_error("agent_once requires a one-shot explorer"));
        }
        // Only Native factory routes use the raw ID. Do not reinterpret a decoded
        // Native ID beginning with "acp:" as an external selector.
        if let Some(SelectionAccount::Native(id)) = selected {
            let id = id.to_owned();
            if let Some(choice) = &mut request.model_selection {
                choice.account_id = id;
            }
        }
        Ok(target)
    }

    pub(super) fn admit_acp_spawn<'a>(
        &self,
        services: &'a super::super::owner::StudioSessionOwner,
        declared: &crate::AgentProfile,
        account: &str,
        request: &AgentSpawn,
    ) -> Result<SpawnAdmission<'a>, ControlError> {
        let profile = if shared_builtin(declared) {
            let revision = self.automatic_acp.get(account).ok_or_else(|| {
                selection_error("account is not available in this dispatch catalog")
            })?;
            let entry = services
                .config
                .with_acp_snapshot(|_, accounts| -> Result<_, ControlError> {
                    let current = services
                        .config
                        .agent_profiles_snapshot()
                        .map_err(ControlError::service)?
                        .catalog
                        .enabled_for_dispatch()
                        .map_err(ControlError::service)?;
                    if !current.profiles.iter().any(|candidate| {
                        candidate.definition.definition_id == declared.definition.definition_id
                            && shared_builtin(candidate)
                    }) {
                        return Err(selection_error(
                            "selected built-in role is no longer enabled",
                        ));
                    }
                    Ok(accounts
                        .definitions
                        .get(account)
                        .filter(|entry| {
                            entry.definition.enabled && entry.connection_revision == *revision
                        })
                        .cloned())
                })
                .map_err(ControlError::service)??
                .ok_or_else(|| {
                    selection_error("account changed since this dispatch catalog was published")
                })?;
            let mut profile = declared.clone();
            profile.binding = crate::AgentBinding::Acp(crate::protocol::AcpAgentConfig {
                account_id: account.to_owned(),
            });
            (profile, entry)
        } else {
            let resolved = services
                .config
                .resolve_acp_child_profile(&request.profile_id)
                .map_err(ControlError::service)?;
            if account != resolved.1.definition.id
                || declared.workspace_mode != resolved.0.workspace_mode
                || declared.system != resolved.0.system
                || (request.model_selection.is_some()
                    && self.automatic_acp.get(account) != Some(&resolved.1.connection_revision))
            {
                return Err(selection_error(
                    "profile changed since this dispatch catalog was published",
                ));
            }
            resolved
        };
        let business = services.acp_business.as_ref().ok_or(ControlError::Closed)?;
        let quota_model_id = request
            .model_selection
            .as_ref()
            .map_or("", |selection| selection.model_id.as_str());
        if business
            .account_runtime()
            .quota_blocked(&profile.1.definition.id, quota_model_id)
        {
            return Err(ControlError::service(acp_quota_error()));
        }
        Ok(SpawnAdmission::Acp {
            business,
            profile: Box::new(profile),
        })
    }
}

pub(in crate::studio::session) fn dispatch_capabilities(
    profile: &crate::AgentProfile,
    backend: crate::AgentBackendKind,
    mode: crate::DelegationMode,
    parent: crate::AgentBackendKind,
) -> pl_tool::collaboration::thread::AgentSpawnCapabilities {
    use crate::{
        AgentBackendKind::Native,
        AgentWorkspaceMode::{Directory, Review, Unrestricted},
    };
    let automatic = mode == crate::DelegationMode::Automatic;
    let native = backend == Native;
    let shared = matches!(profile.workspace_mode, Directory | Unrestricted);
    pl_tool::collaboration::thread::AgentSpawnCapabilities {
        model_selection: automatic,
        model_selection_required: automatic && (native || profile.system),
        parallel: automatic,
        writable_paths: native && profile.workspace_mode == Directory,
        review: parent == Native && native && profile.workspace_mode == Review,
        fork: parent == Native && native && shared,
        evaluation: native,
        session_options: !native && !automatic,
        one_shot: parent == Native
            && (native || automatic)
            && shared_builtin(profile)
            && profile.definition.definition_id == "explorer",
    }
}

pub(in crate::studio::session) fn shared_builtin(profile: &crate::AgentProfile) -> bool {
    profile.enabled
        && profile.system
        && matches!(profile.binding, crate::AgentBinding::Native(_))
        && crate::agent::catalog::acp_child_role(&profile.definition.definition_id)
            .is_some_and(|(_, mode)| profile.workspace_mode == mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn shared_role_uses_only_the_selected_accounts_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let owner = SessionRuntime::default();
        owner.install_explicit_activation(crate::session::ThreadActivation::native_test(
            "root", None,
        ));
        let _root = owner
            .assemble(archive_tests::spec("root".into(), None, dir.path()))
            .await
            .unwrap();
        let mut host = archive_tests::host(&owner, "root");
        host.selection.mode = crate::DelegationMode::Automatic;
        host.automatic_acp.insert("peer".into(), 5);
        let role = &mut host.catalog.profiles[0];
        role.system = true;
        role.definition.definition_id = "executor".into();
        let mut request: AgentSpawn = serde_json::from_value(json!({
            "profileId":"executor", "taskSummary":"title", "message":"task",
            "modelSelection":{"accountId":"acp:peer", "modelId":"model"},
            "writablePaths":[]
        }))
        .unwrap();
        assert!(host.resolve_spawn_role(&mut request, false).is_err());
        request.writable_paths = None;
        assert!(host.resolve_spawn_role(&mut request, true).is_err());
        assert!(matches!(
            host.resolve_spawn_role(&mut request, false),
            Ok(DispatchTarget::External {
                account: "peer",
                ..
            })
        ));
        request.handoff = serde_json::from_value(json!({"context":"fork"})).unwrap();
        assert!(host.resolve_spawn_role(&mut request, false).is_err());
        request.model_selection.as_mut().unwrap().account_id = "native:acp:peer".into();
        request.writable_paths = Some(Vec::new());
        assert!(matches!(
            host.resolve_spawn_role(&mut request, false),
            Ok(DispatchTarget::Native)
        ));
        assert_eq!(request.model_selection.unwrap().account_id, "acp:peer");

        let mut once: AgentSpawn = serde_json::from_value(json!({
            "profileId":"explorer", "taskSummary":"title", "message":"task",
            "modelSelection":{"accountId":"acp:peer", "modelId":"model"}
        }))
        .unwrap();
        host.catalog.profiles[0].definition.definition_id = "explorer".into();
        assert!(
            host.resolve_spawn_role(&mut once, true).is_err(),
            "wrong workspace"
        );
        host.catalog.profiles[0].workspace_mode = crate::AgentWorkspaceMode::Unrestricted;
        host.catalog.profiles[0].system = false;
        assert!(
            host.resolve_spawn_role(&mut once, true).is_err(),
            "user role"
        );
        host.catalog.profiles[0].system = true;
        assert!(matches!(
            host.resolve_spawn_role(&mut once, true),
            Ok(DispatchTarget::External {
                account: "peer",
                ..
            })
        ));
        host.selection.mode = crate::DelegationMode::Profile;
        assert!(
            host.resolve_spawn_role(&mut once, true).is_err(),
            "fixed mode"
        );
        once.model_selection = None;
        assert!(matches!(
            host.resolve_spawn_role(&mut once, true),
            Ok(DispatchTarget::Native)
        ));

        let review = &host.catalog.profiles[1];
        assert!(RoleAccounts::for_profile(review, crate::AgentBackendKind::Acp).is_none());
        assert!(RoleAccounts::for_profile(review, crate::AgentBackendKind::Native).is_some());
    }

    #[test]
    fn preset_cannot_borrow_another_published_account() {
        let published = BTreeMap::from([("peer".into(), 7), ("other".into(), 9)]);
        let preset = RoleAccounts::Preset("peer");
        assert_eq!(preset.external("peer", &published), Some(("peer", 7)));
        assert_eq!(preset.external("other", &published), None);
        assert!(!preset.accepts_native());
        assert_eq!(SelectionAccount::parse("native:peer"), None);
        assert_eq!(SelectionAccount::parse("acp:"), None);
        assert_eq!(
            SelectionAccount::parse("native:native:peer"),
            Some(SelectionAccount::Native("native:peer"))
        );
    }
}
