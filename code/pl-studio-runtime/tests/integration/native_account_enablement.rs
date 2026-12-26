use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Reply, ReplyStage, Step};
use pl_studio_runtime::{
    AccountDomainFrame, AccountIdentity, AccountObservationTarget, AccountSecretUpdate,
    CreateThreadRequest, DelegationMode, DelegationModelResult, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest, NewThreadModelRoute,
    PatchAccountRequest, SetAccountModelEnabledRequest, StudioErrorCode, StudioPromptInput,
    ThreadWorkspaceMode, TurnState, studio_error_from_anyhow,
};
use serde_json::json;

use crate::support::{self, Environment, MODEL, program_error_reply, prompt_step, text_reply};

const ROOT: &str = "root-fixture";
const CHILD: &str = "child-fixture";

fn patch(account: &str, enabled: bool, revision: u64) -> PatchAccountRequest {
    PatchAccountRequest {
        operation_id: format!("set-{account}-{enabled}-{revision}"),
        expected_revision: revision,
        account_id: account.into(),
        enabled: Some(enabled),
        authentication: Default::default(),
        remote_compaction_policy: None,
        response_idle_timeout_secs: Default::default(),
        name: Default::default(),
        base_url: Default::default(),
        template_id: Default::default(),
        protocol: Default::default(),
        secret: AccountSecretUpdate::Preserve,
        custom_models: Default::default(),
    }
}

async fn set_enabled(env: &Environment, account: &str, enabled: bool) -> Result<()> {
    let revision = env.runtime.settings().read()?.config.revision;
    env.runtime
        .accounts()
        .patch(patch(account, enabled, revision))
        .await?;
    Ok(())
}

fn model(account: &str) -> GetDelegationModelRequest {
    GetDelegationModelRequest {
        account_id: account.into(),
        model_id: MODEL.into(),
    }
}

#[tokio::test]
async fn native_account_enablement_persists_and_restores_existing_route() -> Result<()> {
    const FIRST: &str = "Before disabling an existing Native account";
    const BLOCKED: &str = "Blocked while the saved account is disabled";
    const COLD_BLOCKED: &str = "Blocked after restart with the account still disabled";
    const RESTORED: &str = "Resume the same saved route after enabling";
    let mut env = Environment::new(
        vec![
            prompt_step(FIRST, 0, text_reply("before", "before")),
            prompt_step(RESTORED, 1, text_reply("restored", "restored")),
        ],
        vec![],
    )
    .await?;
    let result = async {
        let started = env.start(ThreadWorkspaceMode::Local, FIRST).await?;
        let id = &started.thread.id;
        support::completed(&env, id, FIRST).await?;
        assert_eq!(env.root_provider.recorded().len(), 1);
        let before = env.runtime.settings().read()?;
        let previous_route = env
            .runtime
            .thread_snapshot(id)
            .await?
            .model_route
            .context("route before disable")?;
        let disabled = env
            .runtime
            .accounts()
            .patch(patch(ROOT, false, before.config.revision))
            .await?;
        assert!(disabled.snapshot.catalog.revision > before.catalog.revision);
        assert_eq!(
            disabled
                .snapshot
                .config
                .settings
                .default_account_id
                .as_deref(),
            Some(ROOT)
        );
        let account = disabled
            .snapshot
            .config
            .settings
            .accounts
            .iter()
            .find(|a| a.account_id == ROOT)
            .unwrap();
        assert!(!account.enabled);
        assert!(account.model_enabled_overrides.is_empty());
        let directory = disabled
            .snapshot
            .catalog
            .accounts
            .iter()
            .find(|a| a.account_id == ROOT)
            .unwrap();
        assert!(
            directory
                .effective_models
                .iter()
                .any(|m| m.model_id == MODEL && m.enabled)
        );
        let AccountDomainFrame::Summaries { accounts, .. } = env
            .runtime
            .accounts()
            .read_domain(&AccountObservationTarget::Summaries)?
        else {
            anyhow::bail!("expected the account summaries")
        };
        let summary = accounts
            .iter()
            .find(|a| {
                a.identity
                    == AccountIdentity::Native {
                        account_id: ROOT.into(),
                    }
            })
            .unwrap();
        assert_eq!(summary.native_enabled, Some(false));
        assert!(summary.is_default);

        // A stale writer cannot accidentally re-enable the account.
        assert_eq!(
            studio_error_from_anyhow(
                env.runtime
                    .accounts()
                    .patch(patch(ROOT, true, before.config.revision))
                    .await
                    .unwrap_err()
            )
            .code,
            StudioErrorCode::StaleRevision
        );
        let mut rename = patch(ROOT, true, disabled.snapshot.config.revision);
        rename.enabled = None;
        rename.name = pl_studio_runtime::AccountTextPatch::Set {
            value: "Disabled, still editable".into(),
        };
        let renamed = env.runtime.accounts().patch(rename).await?;
        let edited = renamed
            .snapshot
            .config
            .settings
            .accounts
            .iter()
            .find(|a| a.account_id == ROOT)
            .unwrap();
        assert_eq!(edited.name, "Disabled, still editable");
        assert!(
            !edited.enabled,
            "omitting enabled must keep disabled intent"
        );

        for prompt in [BLOCKED, COLD_BLOCKED] {
            if prompt == COLD_BLOCKED {
                env.restart().await?;
                let settings = env.runtime.settings().read()?.config.settings;
                assert!(
                    !settings
                        .accounts
                        .iter()
                        .find(|a| a.account_id == ROOT)
                        .unwrap()
                        .enabled
                );
            }
            let error = support::submit_turn(&env, id, prompt).await.unwrap_err();
            assert_eq!(
                pl_studio_runtime::studio_error_from_anyhow_ref(&error).reason(),
                Some("nativeAccountDisabled"),
                "{prompt}: {error:#}"
            );
            assert_eq!(
                env.root_provider.recorded().len(),
                1,
                "rejected prompt reached the provider: {prompt}"
            );
        }

        set_enabled(&env, ROOT, true).await?;
        support::submit(&env, id, RESTORED).await?;
        let after = env
            .runtime
            .thread_snapshot(id)
            .await?
            .model_route
            .context("route after re-enable")?;
        assert_eq!(
            (&after.account_id, &after.model_id, after.revision),
            (
                &previous_route.account_id,
                &previous_route.model_id,
                previous_route.revision
            )
        );
        assert_eq!(env.root_provider.recorded().len(), 2);
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn native_account_enablement_blocks_next_request_in_same_turn() -> Result<()> {
    const PROMPT: &str = "The provider will deliver a tool call after the account is disabled";
    let stage = ReplyStage::new();
    let Reply::Sse(events) =
        support::program_reply("list_agent_profiles", "in-flight-tool", json!({}))
    else {
        unreachable!("fixture tool reply is SSE")
    };
    let (first, rest) = events.split_first().context("tool reply has no events")?;
    let env = Environment::new(
        vec![prompt_step(
            PROMPT,
            0,
            stage.gated(vec![first.clone()], rest.to_vec()),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let started = env.start(ThreadWorkspaceMode::Local, PROMPT).await?;
        support::reached(&stage).await?;
        set_enabled(&env, ROOT, false).await?;
        stage.release();
        let turn = support::completed_prompt(&env.runtime, &started.thread.id, PROMPT).await?;
        let TurnState::Failed(failed) = turn.state else {
            anyhow::bail!(
                "next inference must fail locally (not cancel the turn): {:?}",
                turn.state
            );
        };
        ensure!(
            failed.failure().message.contains("account")
                && failed.failure().message.contains("disabled"),
            "local failure did not explain why inference stopped: {:?}",
            failed.failure()
        );
        assert_eq!(env.root_provider.recorded().len(), 1);
        Ok(())
    }
    .await;
    stage.release();
    env.finish(result).await
}

#[tokio::test]
async fn native_account_enablement_rejects_exact_queries_and_direct_dispatch() -> Result<()> {
    const PROMPT: &str = "Directly attempt to dispatch to a disabled Native account";
    const CALL: &str = "disabled-direct-spawn";
    let env = Environment::new(
        vec![
            prompt_step(
                PROMPT,
                0,
                program_error_reply(
                    "spawn_agent",
                    CALL,
                    json!({
                        "profileId": support::EXECUTOR,
                        "taskSummary": "Attempt a known disabled route",
                        "message": "This child must not run",
                        "modelSelection": {"accountId": CHILD, "modelId": MODEL}
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                CALL,
                "disabled",
                1,
                text_reply("dispatch rejected", "rejected"),
            ),
        ],
        vec![],
    )
    .await?;
    let result = async {
        set_enabled(&env, CHILD, false).await?;
        env.runtime
            .accounts()
            .set_model_enabled(SetAccountModelEnabledRequest {
                operation_id: "disable-root-model-for-query".into(),
                account_id: ROOT.into(),
                model_id: MODEL.into(),
                enabled: false,
            })?;
        let list = env
            .runtime
            .delegation()
            .list_models(ListDelegationModelsRequest::default())
            .await?;
        assert!(list.accounts.is_empty());
        let batch = env
            .runtime
            .delegation()
            .get_models(GetDelegationModelsRequest {
                models: vec![model(CHILD), model(ROOT)],
                evaluation_page: None,
            })
            .await?;
        assert_eq!(batch.catalog_revision, list.catalog_revision);
        assert_eq!(batch.results.len(), 2);
        for (entry, account, reason, model_enabled) in [
            (&batch.results[0], CHILD, "nativeAccountDisabled", true),
            (&batch.results[1], ROOT, "nativeModelDisabled", false),
        ] {
            let DelegationModelResult::Error {
                account_id,
                model_id,
                error,
            } = entry
            else {
                anyhow::bail!("selector returned candidate detail for a disabled model");
            };
            assert_eq!((account_id.as_str(), model_id.as_str()), (account, MODEL));
            assert_eq!(
                (error.code, error.reason()),
                (StudioErrorCode::Unavailable, Some(reason))
            );
            let management = env.runtime.delegation().get_model(model(account)).await?;
            assert!(!management.available);
            assert_eq!(management.descriptor.enabled, model_enabled);
            ensure!(
                management
                    .unavailable_reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("disabled"))
            );
        }
        env.runtime
            .accounts()
            .set_model_enabled(SetAccountModelEnabledRequest {
                operation_id: "enable-root-model-for-dispatch".into(),
                account_id: ROOT.into(),
                model_id: MODEL.into(),
                enabled: true,
            })?;
        let started = env
            .runtime
            .create_thread_command(
                env.project.id.clone(),
                CreateThreadRequest {
                    title: Some("Native account dispatch guard".into()),
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: format!("input-{PROMPT}"),
                        text: PROMPT.into(),
                        attachments: vec![],
                    },
                    mode: "mode.auto".into(),
                    route: NewThreadModelRoute {
                        account_id: ROOT.into(),
                        model_id: MODEL.into(),
                        effort: None,
                    },
                    service_tier: None,
                    delegation_mode: Some(DelegationMode::Automatic),
                    delegation_preference: None,
                    workspace_mode: ThreadWorkspaceMode::Local,
                },
                None,
            )
            .await?;
        support::completed(&env, &started.thread.id, PROMPT).await?;
        assert!(env.child_provider.recorded().is_empty());
        ensure!(
            support::tool_output(&env.root_provider, CALL)?
                .contains("Native model account is disabled")
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn account_idle_timeout_patch_keeps_sets_and_restores_the_override() -> Result<()> {
    use pl_studio_runtime::{AccountTextPatch, ResponseIdleTimeoutPatch};

    let env = Environment::new(vec![], vec![]).await?;
    let result = async {
        let read = || -> Result<(u64, Option<u64>)> {
            let snapshot = env.runtime.settings().read()?.config;
            let account = snapshot
                .settings
                .accounts
                .iter()
                .find(|account| account.account_id == ROOT)
                .context("fixture account")?;
            Ok((snapshot.revision, account.response_idle_timeout_secs))
        };
        let request = |revision, id: &str, intent| PatchAccountRequest {
            expected_revision: revision,
            operation_id: id.into(),
            enabled: None,
            response_idle_timeout_secs: intent,
            ..patch(ROOT, true, revision)
        };
        let (mut revision, initial) = read()?;
        assert_eq!(initial, None);
        for (id, intent, expected) in [
            (
                "set-idle",
                ResponseIdleTimeoutPatch::Set { value: 45 },
                Some(45),
            ),
            ("rename", ResponseIdleTimeoutPatch::Keep, Some(45)),
            ("clear-idle", ResponseIdleTimeoutPatch::Restore, None),
        ] {
            let mut patch = request(revision, id, intent);
            if id == "rename" {
                patch.name = AccountTextPatch::Set {
                    value: "Renamed fixture".into(),
                };
            }
            env.runtime.accounts().patch(patch).await?;
            let (next_revision, value) = read()?;
            revision = next_revision;
            assert_eq!(value, expected, "{id}");
        }
        for value in [0, 14, 3601] {
            let invalid = request(
                revision,
                &format!("invalid-idle-{value}"),
                ResponseIdleTimeoutPatch::Set { value },
            );
            let error = env.runtime.accounts().patch(invalid).await.unwrap_err();
            assert!(format!("{error:#}").contains("response_idle_timeout_secs"));
            assert_eq!(read()?, (revision, None), "invalid value must not be saved");
        }
        Ok(())
    }
    .await;
    env.finish(result).await
}
