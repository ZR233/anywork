use super::super::settings_api::{validated_route, validated_thread_route};
use crate::{CommandEffectPoint, SetThreadModelRouteRequest, ThreadModelRouteCommandReply};
use anyhow::{Context, Result};

use super::super::StudioRuntime;

impl StudioRuntime {
    /// Returns the configured default for a Mode from the runtime's configuration owner.
    pub fn default_model_route(
        &self,
        mode: &crate::mode::ThreadModeId,
    ) -> anyhow::Result<crate::NewThreadModelRoute> {
        let snapshot = self.config_runtime.read()?;
        let route = snapshot.config.mode_model_route(mode)?;
        Ok(crate::NewThreadModelRoute {
            account_id: route.account_id.to_string(),
            model_id: route.model_id.clone(),
            effort: route
                .effort
                .as_ref()
                .map(|effort| effort.as_str().to_owned()),
        })
    }

    pub async fn save_thread_model_route(
        &self,
        thread_id: &str,
        request: SetThreadModelRouteRequest,
    ) -> Result<ThreadModelRouteCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.session_commands
            .save_thread_model_route(thread_id, request, &self.accounts)
            .await
    }
}

impl super::super::SessionCommandOwner {
    async fn save_thread_model_route(
        &self,
        thread_id: &str,
        request: SetThreadModelRouteRequest,
        accounts: &super::super::AccountServices,
    ) -> Result<ThreadModelRouteCommandReply> {
        use super::super::command_receipts::{command_receipt, resource_stamp};
        anyhow::ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
        let record = self.reads.canonical().require_directory_thread(thread_id)?;
        anyhow::ensure!(
            record.parent_thread_id.is_none(),
            "child Thread model routes are frozen by their Agent Profile"
        );
        let update = self.admit_native_update(thread_id).await?;
        let thread = &update.thread;
        anyhow::ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
        let state = thread.snapshot();
        let settings = accounts.config_runtime.read()?;
        let route_extension_id = crate::studio::model_route::MODEL_ROUTE_EXTENSION;
        let previous = state
            .extensions
            .get(route_extension_id)
            .context("Thread has no saved model route")?;
        if previous.revision != request.expected_model_route_revision {
            return Err(crate::ConfigRuntimeError::StaleRevision {
                expected: request.expected_model_route_revision,
                actual: previous.revision,
            }
            .into());
        }
        let directory_mode = record
            .mode
            .clone()
            .context("Native root has no workflow mode")?;
        let mode =
            pl_studio_session::thread_projection::saved_mode(&state)?.unwrap_or(directory_mode);
        crate::mode::saved_registered_mode(&state)?
            .or_else(|| self.thread_factory.thread_modes().snapshot().mode(&mode))
            .context("current Thread Mode is unavailable")?;
        let previous_model = crate::studio::model_route::decode(&previous.payload)?.model;
        let model = validated_thread_route(
            &settings.config,
            &format!("Thread {thread_id}"),
            &previous_model,
            &request,
        )?;
        let selector = crate::studio::model_route::ThreadModelSelection {
            model,
            service_tier: request.service_tier,
        };
        // The session owns speed. Preserve the existing preference write only
        // when the user changes the model or effort, not on speed-only edits.
        let update_mode_default = previous_model != selector.model;
        let route = selector.resolve(&settings.config)?;
        crate::studio::delegation::validate_credential(&route)?;
        let committed = match thread
            .mutate_extensions(vec![
                any_agent::thread::extensions::ExtensionMutation::Put {
                    id: route_extension_id.into(),
                    expected_revision: Some(request.expected_model_route_revision),
                    payload: crate::studio::model_route::encode(&selector)?,
                },
            ])
            .await
        {
            Ok(committed) => committed,
            Err(any_agent::thread::ThreadError::ExtensionConflict {
                id,
                expected: Some(expected),
                actual: Some(actual),
            }) if id == route_extension_id => {
                return Err(crate::ConfigRuntimeError::StaleRevision { expected, actual }.into());
            }
            Err(error) => return Err(error.into()),
        };
        let route_changed = previous.payload
            != committed
                .get(route_extension_id)
                .context("committed route missing")?
                .payload;
        let route_revision = committed
            .get(route_extension_id)
            .context("committed route missing")?
            .revision;

        let mut confirmed_settings = settings.clone();
        let mut default_changed = false;
        let mut mode_default_saved = false;
        let mut warning = None;
        if update_mode_default {
            match accounts
                .config_runtime
                .update_with_effective(None, |desired, effective| {
                    let candidate = validated_route(
                        effective,
                        &format!("Thread Mode {mode}"),
                        &request.account_id,
                        &request.model_id,
                        selector.model.effort.as_ref().map(|effort| effort.as_str()),
                    )
                    .map_err(|error| crate::PureError::ConfigError(error.to_string()))?;
                    let mut config = desired.clone();
                    default_changed = config.mode_model_routes.get(&mode) != Some(&candidate);
                    config.mode_model_routes.insert(mode.clone(), candidate);
                    Ok(config)
                }) {
                Ok(updated) => {
                    confirmed_settings = updated;
                    mode_default_saved = true;
                }
                Err(error) => {
                    default_changed = false;
                    warning = Some(format!(
                        "current Thread was updated, but its Mode default was not saved: {error}"
                    ));
                }
            }
        }
        let snapshot = self.reads.thread_snapshot(thread_id).await?;
        let runtime = snapshot
            .runtime
            .context("Thread runtime snapshot is unavailable")?;
        let mut targets = vec![resource_stamp(
            self.domain.owner_epoch(),
            format!("thread-route:{thread_id}"),
            route_revision,
        )];
        if mode_default_saved {
            targets.push(resource_stamp(
                self.domain.owner_epoch(),
                "settings",
                confirmed_settings.revision,
            ));
        }
        Ok(ThreadModelRouteCommandReply {
            runtime,
            receipt: command_receipt(
                request.operation_id,
                route_changed || default_changed,
                targets,
                CommandEffectPoint::NextModelRequest,
                false,
            ),
            settings: accounts.read_settings()?,
            mode_default_saved,
            warning,
        })
    }
}
