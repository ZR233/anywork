//! Input, configuration, listing and close on the target ACP generation.
use super::*;

impl SessionCommandOwner {
    pub(super) async fn take_started_acp_observation(
        &self,
        target: AcpSessionTarget,
    ) -> Result<AcpSessionObservation> {
        let resources = self.business_resources(&target)?;
        let (observer, _) = resources
            .session()?
            .attach_parked()
            .map_err(projection::failure)?
            .context("ACP observation is already claimed")?;
        let active_skills = resources.observe_active_skills();
        let activity = resources.subscribe_activity();
        Ok(AcpSessionObservation::new(
            observer,
            &resources,
            None,
            activity,
            resources.subscribe_workflow(),
            active_skills,
        ))
    }

    // Hold the child publication permit until the caller's protocol operation returns.
    async fn admit_acp_input(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<(Arc<AcpResources>, Option<tokio::sync::OwnedMutexGuard<()>>), AcpBusinessFailure>
    {
        let resources = self.business_resources(target)?;
        let publication = self.acp_child_publication(target, &resources).await?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        Ok((resources, publication))
    }

    async fn acp_child_publication(
        &self,
        target: &AcpSessionTarget,
        resources: &AcpResources,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, AcpBusinessFailure> {
        let (_, member) = self
            .directory
            .directory_facts(&target.thread_id)
            .ok_or_else(|| projection::failure(sdk::Error::NotReady))?;
        if member.is_root_agent() {
            return Ok(None);
        }
        let guard = resources
            .try_hold_prompt_publication()
            .map_err(projection::failure)?;
        // Resolve again under the publication permit: the first lookup may predate the
        // temporary close seal, and a committed close survives a failed publication.
        self.business_resources(target)?;
        self.ensure_acp_input_not_explicitly_closed(&target.thread_id)
            .await?;
        Ok(Some(guard))
    }

    pub(super) async fn prompt_acp_session(
        &self,
        target: AcpSessionTarget,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let (resources, _publication) = self.admit_acp_input(&target).await?;
        if !resources.association_published().await {
            return Err(projection::failure(sdk::Error::NotReady));
        }
        let first = self.acp_first_prompt_reference(&target);
        let Some(reference) = first else {
            return submit_acp_prompt(&resources, AcpPrompt::User(content))
                .await
                .map(projection::run);
        };
        let events = self.directory.clone();
        // The lifecycle worker owns first-input admission and its fallback label
        // even if the caller stops waiting.
        self.run_thread_lifecycle_operation(async move {
            let title_prompt = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let result = submit_acp_prompt(&resources, AcpPrompt::User(content)).await;
            if result.is_ok() {
                record_acp_prompt_title(
                    &resources,
                    &events,
                    &target,
                    Some(reference),
                    &title_prompt,
                )
                .await;
            }
            Ok(result.map(projection::run))
        })
        .await
        .map_err(|error| {
            if self.domain.shutdown_committed() {
                projection::failure(sdk::Error::Closed)
            } else {
                projection::preparation(&error.to_string())
            }
        })?
    }

    pub(super) async fn replace_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let (resources, _publication) = self.admit_acp_input(&target).await?;
        submit_acp_prompt(&resources, AcpPrompt::Replace { content, run })
            .await
            .map(projection::run)
    }

    pub(super) async fn interrupt_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .interrupt_run(sdk::RunId {
                instance: run.instance,
                sequence: run.sequence,
            })
            .await
            .map_err(projection::failure)
    }

    pub(super) async fn configure_acp_session(
        &self,
        target: AcpSessionTarget,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<(), AcpBusinessFailure> {
        let (resources, _publication) = self.admit_acp_input(&target).await?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .set_config(id.clone(), value.clone())
            .await
            .map_err(projection::failure)?;
        let paths = self.store.product().paths().clone();
        let thread_id = target.thread_id.clone();
        let account_id = resources.account_summary.id.clone();
        if let Err(error) = self
            .acp_business
            .config_store
            .record_selection(paths, thread_id.clone(), account_id, id.clone(), value)
            .await
        {
            tracing::warn!(
                %thread_id,
                config_id = %id.0,
                %error,
                "ACP peer accepted config change, but persisting desired config failed"
            );
            return Err(projection::preparation(&format!(
                "ACP config change succeeded on peer, but saving session config failed: {error}"
            )));
        }
        Ok(())
    }

    pub(super) async fn set_acp_session_mode(
        &self,
        target: AcpSessionTarget,
        mode: SessionModeId,
    ) -> Result<(), AcpBusinessFailure> {
        let (resources, _publication) = self.admit_acp_input(&target).await?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .set_mode(mode.clone())
            .await
            .map_err(projection::failure)?;
        let paths = self.store.product().paths().clone();
        let thread_id = target.thread_id.clone();
        let account_id = resources.account_summary.id.clone();
        if let Err(error) = self
            .acp_business
            .config_store
            .record_legacy_mode(paths, thread_id.clone(), account_id, mode.clone())
            .await
        {
            tracing::warn!(
                %thread_id,
                mode = %mode.0,
                %error,
                "ACP peer accepted mode change, but persisting desired config failed"
            );
            return Err(projection::preparation(&format!(
                "ACP mode change succeeded on peer, but saving session config failed: {error}"
            )));
        }
        Ok(())
    }

    pub(super) async fn set_acp_thread_mode(
        &self,
        target: AcpSessionTarget,
        mode_id: crate::mode::ThreadModeId,
    ) -> Result<AcpWorkflowStateSnapshot, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        let snapshot = resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .snapshot()
            .await
            .map_err(projection::failure)?;
        if snapshot.closing || !snapshot.ready || snapshot.active_run.is_some() {
            return Err(projection::failure(sdk::Error::Busy));
        }
        let wp = resources
            .workflow_plan
            .get()
            .ok_or_else(|| projection::preparation("ACP workflow owner is unavailable"))?;
        let normalized = mode_id.legacy_builtin_replacement().unwrap_or(mode_id);
        let catalog = self.thread_factory.thread_modes().snapshot();
        let registered = catalog
            .mode(&normalized)
            .ok_or_else(|| projection::failure(sdk::Error::InvalidOption))?;
        wp.set_mode(normalized, &registered)
            .await
            .map_err(|error| projection::preparation(&error.to_string()))
    }

    pub(super) async fn list_acp_sessions(
        &self,
        target: AcpSessionTarget,
        request: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let events = &self.directory;
        let source = events
            .directory_facts(&target.thread_id)
            .and_then(|(_, agent)| {
                let AgentBackend::Acp { reference } = agent.backend else {
                    return None;
                };
                request
                    .cwd
                    .as_deref()
                    .is_none_or(|cwd| cwd.to_str() == Some(reference.cwd.as_str()))
                    .then_some(reference)
            });
        let mut response = resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .list(request)
            .await
            .map_err(projection::failure)?;
        let probe_root = self.store.product().paths().acp_probe_root();
        let probe_root = dunce::simplified(&probe_root);
        let paths = self.store.product().paths().clone();
        let account_id = resources.account_summary.id.clone();
        let probe_account_id = account_id.clone();
        let probes = tokio::task::spawn_blocking(move || {
            crate::studio::runtime::acp_accounts::config_cache::known_probe_ids(
                &paths,
                &probe_account_id,
            )
        })
        .await
        .map_err(|error| projection::preparation(&error.to_string()))?;
        response.sessions.retain(|session| {
            !dunce::simplified(&session.cwd).starts_with(probe_root)
                && !probes.contains(session.session_id.0.as_ref())
        });
        if let Some(source) = source
            && let Some(_gate) = resources.title_update_admission().await
        {
            events
                .record_acp_list_titles(&target.thread_id, &source, &response.sessions)
                .await;
        }
        // Exclude remote sessions already bound to an existing Studio thread so external
        // adoption cannot mint a duplicate thread sharing the same remote ACP context.
        let bound_remote_ids = events.bound_acp_session_ids(&account_id);
        response
            .sessions
            .retain(|session| !bound_remote_ids.contains(session.session_id.0.as_ref()));
        Ok(response)
    }

    pub(super) async fn close_acp_session(
        &self,
        target: AcpSessionTarget,
        workspace: &crate::studio::runtime::lifecycle::WorkspaceRecovery,
    ) -> Result<AcpBusinessClose> {
        let id = crate::SessionId::new(target.session_id)?;
        let owner = self
            .domain
            .table()
            .get(&id)
            .context("ACP Session owner is missing")?;
        let identity = owner
            .acp_identity(&target.thread_id)
            .context("ACP product identity is missing")?;
        ensure!(
            identity.agent_id.as_str() == target.agent_id && identity.session_id == id,
            "ACP product identity is stale"
        );
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP member is missing")?;
        ensure!(
            resources.instance == target.instance,
            "ACP runtime generation is stale"
        );
        let is_root = identity.parent_agent_id.is_none();
        let root_seal = is_root
            .then(|| owner.seal_acp_root_close(&target.thread_id, &resources))
            .transpose()?;
        let operation = owner.agent_operation(&target.thread_id).await;
        ensure!(
            owner
                .resident_acp(&target.thread_id)?
                .is_some_and(|current| Arc::ptr_eq(&current, &resources)),
            "ACP runtime generation is stale"
        );
        let _seal = root_seal.unwrap_or_else(|| owner.seal_agent_operation(&target.thread_id));
        drop(operation);
        let (session_report, member_error) = if is_root {
            let report =
                tokio::time::timeout(AcpResources::CLOSE_OBSERVATION, owner.close_session())
                    .await
                    .map_err(|_| {
                        crate::StudioError::new(
                            crate::StudioErrorCode::Busy,
                            "ACP Session is still closing",
                            true,
                        )
                    })?;
            (Some(report), None)
        } else {
            (None, owner.close(&target.thread_id).await.err())
        };
        if let Some(lease) = workspace.lease(&target.thread_id)
            && lease.state == crate::studio::worktree::worktree_lease::WorktreeLeaseState::Preserved
        {
            workspace
                .publish_worktree_recovery(Some("ACP worktree retained after close"), &lease)
                .await;
        }
        let outcome = resources.outcome().await;
        let errors = session_report
            .iter()
            .flat_map(|report| report.members.iter())
            .flat_map(|member| member.errors.iter().map(|error| (&member.thread_id, error)))
            .chain(
                session_report
                    .iter()
                    .flat_map(|report| report.errors.iter())
                    .chain(member_error.iter())
                    .map(|error| (&target.thread_id, error)),
            );
        let mut owner_failures = Vec::new();
        for (thread_id, failure) in errors {
            if let Some(error) = failure.acp_close_error() {
                return Err(error.clone().into());
            }
            owner_failures.push(AcpMemberCloseFailure {
                thread_id: thread_id.clone(),
                message: failure.to_string(),
            });
        }
        // If a dependency prevented close admission, keep that original report.
        // A member already admitted to close returns its typed local outcome.
        if resources.cancellation.is_cancelled()
            && owner_failures.is_empty()
            && session_report
                .as_ref()
                .is_none_or(|report| report.succeeded())
        {
            outcome.require_complete()?;
        }
        let mut result = projection::close(outcome);
        result.owner_failures = owner_failures;
        Ok(result)
    }
}
