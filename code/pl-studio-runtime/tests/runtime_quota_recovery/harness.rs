use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use pl_model::config::{AccountConfig, AccountId, ModelRouteConfig, builtin_account_catalog};
use pl_model::model::{CatalogModel, ModelTransportProfile};
use pl_provider_fixture::{
    FAST_QUOTA_KEY, FixtureOptions, FixtureServer, PLAN_QUOTA_KEY, PlanQuotaFixtureState,
    PlanQuotaWindowFixture, PlanQuotaWindowKind, Protocol, ProviderUsageControl, RealtimeToolCall,
    RecordedRequest, Reply, Step,
};
use pl_studio_runtime::{
    AccountAuthenticationIntent, AccountDomainFrame, AccountObservationTarget,
    AccountQuotaRestriction, AccountQuotaRestrictionReason, AccountSecretUpdate,
    AccountUsageObservation, ConfigPaths, CreateThreadRequest, DelegationMode, NewThreadModelRoute,
    PatchAccountRequest, SkillSearchOptions, StudioConfig, StudioConfigurationSource,
    StudioHostKind, StudioPromptInput, StudioRuntime, StudioRuntimeOptions, SubmitPromptRequest,
    ThreadWorkspaceMode, Turn, TurnState, WorkspaceRecord,
    history::{HISTORY_PROTOCOL_VERSION, HistoryBusinessRowHead, HistoryDemand, HistoryTurnState},
};
use serde_json::{Value, json};

pub(super) const ROOT_ACCOUNT: &str = "root-fixture";
pub(super) const ROOT_MODEL: &str = "quota-root-model";
pub(super) const NATIVE_QUOTA_ERROR: &str =
    "Native model is temporarily unavailable due to quota restrictions";

const CATALOG_PROVIDER_SUFFIXES: &[&str] = &["openai", "openai-second", "deepseek", "mimo"];

#[derive(Clone, Copy)]
pub(super) struct QuotaTargetSpec {
    pub template_id: &'static str,
    pub account_id: &'static str,
    pub model_id: &'static str,
    pub expected_protocol: &'static str,
    pub expected_catalog: &'static str,
    pub expected_inference_path: &'static str,
    pub fake_key: &'static str,
    pub effort: Option<&'static str>,
}

pub(super) const ZHIPU_TARGET: QuotaTargetSpec = QuotaTargetSpec {
    template_id: "zhipu-coding-plan",
    account_id: "zhipu-quota",
    model_id: "glm-5.3",
    expected_protocol: "zhipu",
    expected_catalog: "zhipu-responses",
    expected_inference_path: "/v1/responses",
    fake_key: PLAN_QUOTA_KEY,
    effort: None,
};

pub(super) const DEEPSEEK_TARGET: QuotaTargetSpec = QuotaTargetSpec {
    template_id: "deepseek",
    account_id: "deepseek-quota",
    model_id: "deepseek-flash",
    expected_protocol: "deep_seek",
    expected_catalog: "deepseek",
    expected_inference_path: "/v1/responses",
    fake_key: FAST_QUOTA_KEY,
    effort: None,
};

pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs()
        .try_into()
        .expect("unix seconds fit i64")
}

pub(super) fn deadline() -> Duration {
    Duration::from_secs(30)
}

pub(super) fn auto_check_deadline() -> Duration {
    Duration::from_secs(20)
}

fn root_text_reply(text: &str, id: &str) -> Reply {
    Reply::Sse(pl_provider_fixture::responses_text(text, id, ROOT_MODEL))
}

fn run_code_reply(call: &str, lua_body: &str) -> Reply {
    let invocation = RealtimeToolCall {
        item_id: call,
        call_id: call,
        name: "run_code",
        arguments: json!({ "input": format!("--! wake_ms=-1\n{lua_body}") }).to_string(),
    };
    Reply::Sse(pl_provider_fixture::responses_tool_calls(
        call,
        ROOT_MODEL,
        &[invocation],
    ))
}

pub(super) fn lua_inspect_candidate(account_id: &str, model_id: &str) -> String {
    format!(
        r#"local list = tools.list_delegation_models{{}}
local details = tools.get_delegation_models{{models={{ {{accountId="{account_id}", modelId="{model_id}"}} }} }}
local account = false
local model = false
for _, candidate in ipairs(list.accounts or {{}}) do
  if candidate.accountId == "{account_id}" then
    account = candidate
    for _, item in ipairs(candidate.models or {{}}) do
      if item.modelId == "{model_id}" then
        model = item
      end
    end
  end
end
return {{account=account, model=model, detail=details.results[1]}}"#
    )
}

fn lua_try_spawn(profile_id: &str, target: QuotaTargetSpec, message: &str) -> String {
    let effort = target
        .effort
        .map(|value| format!(r#", effort="{value}""#))
        .unwrap_or_default();
    format!(
        r#"local ok, res = pcall(function()
  return tools.spawn_agent{{
    profileId="{profile_id}",
    taskSummary="Quota admission probe",
    message="{message}",
    modelSelection={{accountId="{account}", modelId="{model}"{effort}}}
  }}
end)
if ok then
  return {{ok=true, result=res}}
end
return {{ok=false, error=tostring(res)}}"#,
        account = target.account_id,
        model = target.model_id,
    )
}

pub(super) fn plan_snapshot(
    five_hour_pct: f64,
    five_hour_reset: Option<i64>,
    weekly_pct: f64,
    weekly_reset: Option<i64>,
    mcp_pct: Option<f64>,
) -> PlanQuotaFixtureState {
    let mut windows = vec![
        PlanQuotaWindowFixture::new(
            PlanQuotaWindowKind::FiveHour,
            five_hour_pct,
            five_hour_reset,
        ),
        PlanQuotaWindowFixture::new(PlanQuotaWindowKind::Weekly, weekly_pct, weekly_reset),
    ];
    if let Some(mcp_pct) = mcp_pct {
        windows.push(PlanQuotaWindowFixture::new(
            PlanQuotaWindowKind::McpMonthly,
            mcp_pct,
            five_hour_reset,
        ));
    }
    PlanQuotaFixtureState::Snapshot {
        level: Some("fixture-plan".to_owned()),
        windows,
    }
}

pub(super) struct QuotaHarness {
    _temp: tempfile::TempDir,
    home: PathBuf,
    pub root_provider: FixtureServer,
    pub usage_provider: FixtureServer,
    pub usage: ProviderUsageControl,
    pub runtime: StudioRuntime,
    project: WorkspaceRecord,
    pub target: QuotaTargetSpec,
    restart_config: StudioConfig,
    next_root_step: usize,
    root_thread: Option<String>,
}

impl QuotaHarness {
    /// Uses `StudioConfigurationSource::Transient` from the first boot so no keyless startup
    /// `GET /v1/models` fires while `config.toml` remains free of inline credentials.
    pub(super) async fn new_transient(
        target: QuotaTargetSpec,
        usage_steps: Vec<Step>,
    ) -> Result<Self> {
        Self::build(target, usage_steps, false).await
    }

    /// Uses `StudioConfigurationSource::User` so `accounts().patch` can rotate credentials.
    /// Arms one owned 401 reject for the unavoidable keyless startup `GET /v1/models` probe.
    pub(super) async fn new_user(target: QuotaTargetSpec, usage_steps: Vec<Step>) -> Result<Self> {
        Self::build(target, usage_steps, true).await
    }

    async fn build(
        target: QuotaTargetSpec,
        usage_steps: Vec<Step>,
        use_user_config: bool,
    ) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo)?;
        std::fs::write(repo.join("README.md"), "quota recovery integration\n")?;

        let root_provider = FixtureServer::start(Vec::new()).await?;
        let usage_provider = FixtureServer::start_with_options(
            usage_steps,
            FixtureOptions {
                provider_usage: true,
                ..Default::default()
            },
        )
        .await?;
        let usage = usage_provider
            .provider_usage()
            .context("fixture provider_usage handle missing")?;

        let mut config = StudioConfig::default_config()?;
        config.deepseek_web_search.enabled = false;
        config.deepseek_web_search.fetch_enabled = false;
        config.models.accounts.clear();

        let mut root_model = CatalogModel::compatible(ROOT_MODEL);
        root_model
            .spec
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        root_model.spec.capabilities.instruction_snapshot_overrides = true;
        config.models.accounts.insert(
            AccountId::new(ROOT_ACCOUNT)?,
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    ROOT_ACCOUNT,
                    root_provider.base_url(),
                ),
                vec![root_model],
            ),
        );

        let account = build_target_account(target, usage_provider.base_url())?;
        config
            .models
            .accounts
            .insert(AccountId::new(target.account_id)?, account);

        let root_route = ModelRouteConfig {
            account_id: AccountId::new(ROOT_ACCOUNT)?,
            model_id: ROOT_MODEL.into(),
            effort: None,
        };
        for selected in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *selected = root_route.clone();
        }

        let paths = ConfigPaths::from_config_dir(&home);
        super::config::config_store(paths).save(&config)?;
        ensure_no_inline_credentials(&home)?;

        let mut restart_config = config;
        let configuration = if use_user_config {
            usage.allow_initial_keyless_models_get();
            StudioConfigurationSource::User
        } else {
            let target_id = AccountId::new(target.account_id)?;
            restart_config
                .models
                .accounts
                .get_mut(&target_id)
                .context("target account missing from transient config")?
                .bearer_token = Some(target.fake_key.to_owned());
            StudioConfigurationSource::Transient(Box::new(restart_config.clone()))
        };
        let runtime = Box::pin(StudioRuntime::initialize(Self::options(
            &home,
            configuration,
        )))
        .await?;
        let project = runtime.open_project(&repo).await?;
        let mut harness = Self {
            _temp: temp,
            home,
            root_provider,
            usage_provider,
            usage,
            runtime,
            project,
            target,
            restart_config,
            next_root_step: 0,
            root_thread: None,
        };
        if use_user_config {
            harness
                .patch_secret(
                    &format!("seed-secret-{}", target.account_id),
                    target.fake_key,
                )
                .await?;
        }
        Ok(harness)
    }

    fn options(home: &Path, configuration: StudioConfigurationSource) -> StudioRuntimeOptions {
        StudioRuntimeOptions {
            studio_home: Some(home.to_owned()),
            // StudioHostKind::Test binds ConfigStore::new (MemoryCredentialStore), so tests never
            // read or write the OS keyring.
            host: StudioHostKind::Test,
            configuration,
            skill_search: SkillSearchOptions {
                include_default_user_dir: false,
                additional_dirs: Vec::new(),
            },
            ..StudioRuntimeOptions::desktop()
        }
    }

    /// Shuts down and re-initializes against the same isolated `home` (real settings/usage
    /// storage binding). Because `StudioHostKind::Test` rebuilds an empty `MemoryCredentialStore`
    /// on every `initialize`, pass the identical root and target config (with the same fake key)
    /// via `StudioConfigurationSource::Transient` before `load_cache()` runs.
    pub(super) async fn restart(&mut self) -> Result<()> {
        self.runtime.shutdown_runtime().await?;
        ensure_no_inline_credentials(&self.home)?;
        let configuration =
            StudioConfigurationSource::Transient(Box::new(self.restart_config.clone()));
        self.runtime = Box::pin(StudioRuntime::initialize(Self::options(
            &self.home,
            configuration,
        )))
        .await?;
        Ok(())
    }

    pub(super) async fn patch_secret(&mut self, operation_id: &str, value: &str) -> Result<()> {
        let revision = self.runtime.settings().read()?.config.revision;
        self.runtime
            .accounts()
            .patch(PatchAccountRequest {
                operation_id: operation_id.to_owned(),
                expected_revision: revision,
                account_id: self.target.account_id.into(),
                enabled: None,
                authentication: AccountAuthenticationIntent::Keep,
                remote_compaction_policy: None,
                response_idle_timeout_secs: Default::default(),
                name: Default::default(),
                base_url: Default::default(),
                template_id: Default::default(),
                protocol: Default::default(),
                secret: AccountSecretUpdate::Replace {
                    value: value.to_owned(),
                },
                custom_models: Default::default(),
            })
            .await?;
        let target_id = AccountId::new(self.target.account_id)?;
        self.restart_config
            .models
            .accounts
            .get_mut(&target_id)
            .context("target account missing from restart config")?
            .bearer_token = Some(value.to_owned());
        Ok(())
    }

    pub(super) async fn check_and_read_usage(&self) -> Result<AccountUsageObservation> {
        self.runtime
            .accounts()
            .check_usage(self.target.account_id)
            .await?;
        self.read_usage()
    }

    pub(super) fn read_usage(&self) -> Result<AccountUsageObservation> {
        let AccountDomainFrame::Usage { accounts, .. } = self
            .runtime
            .accounts()
            .read_domain(&AccountObservationTarget::Usage)?
        else {
            anyhow::bail!("expected AccountDomainFrame::Usage");
        };
        accounts
            .into_iter()
            .find(|row| row.account_id == self.target.account_id)
            .with_context(|| format!("missing usage observation for {}", self.target.account_id))
    }

    pub(super) fn account_enabled(&self) -> Result<bool> {
        let settings = self.runtime.settings().read()?;
        settings
            .config
            .settings
            .accounts
            .iter()
            .find(|row| row.account_id == self.target.account_id)
            .map(|row| row.enabled)
            .with_context(|| format!("account {} missing from settings", self.target.account_id))
    }

    pub(super) async fn wait_for_usage(
        &self,
        timeout: Duration,
        mut predicate: impl FnMut(&AccountUsageObservation) -> bool,
    ) -> Result<AccountUsageObservation> {
        let obs = self
            .runtime
            .accounts()
            .open_observation(AccountObservationTarget::Usage)?;
        let matched = tokio::time::timeout(timeout, async {
            while let Some(frame) = obs.next().await? {
                let AccountDomainFrame::Usage { accounts, .. } = frame else {
                    continue;
                };
                if let Some(row) = accounts
                    .into_iter()
                    .find(|row| row.account_id == self.target.account_id)
                    && predicate(&row)
                {
                    return Ok::<_, anyhow::Error>(row);
                }
            }
            anyhow::bail!(
                "usage observation ended before predicate matched for {}",
                self.target.account_id
            )
        })
        .await
        .with_context(|| {
            format!(
                "timed out waiting for usage observation on {}",
                self.target.account_id
            )
        })?;
        obs.close().await?;
        matched
    }

    pub(super) async fn start_target_thread(
        &self,
        delegation_mode: DelegationMode,
        prompt: &str,
    ) -> Result<String> {
        self.start_thread(
            self.target.account_id,
            self.target.model_id,
            self.target.effort,
            delegation_mode,
            prompt,
        )
        .await
    }

    async fn start_thread(
        &self,
        account_id: &str,
        model_id: &str,
        effort: Option<&str>,
        delegation_mode: DelegationMode,
        prompt: &str,
    ) -> Result<String> {
        let started = Box::pin(self.runtime.create_thread_command(
            self.project.id.clone(),
            CreateThreadRequest {
                title: Some(format!("quota-{prompt}")),
                input: StudioPromptInput {
                    session_references: Vec::new(),
                    input_id: format!("input-{prompt}"),
                    text: prompt.to_owned(),
                    attachments: Vec::new(),
                },
                mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                route: NewThreadModelRoute {
                    account_id: account_id.into(),
                    model_id: model_id.into(),
                    effort: effort.map(str::to_owned),
                },
                service_tier: None,
                delegation_mode: Some(delegation_mode),
                delegation_preference: None,
                workspace_mode: ThreadWorkspaceMode::Local,
            },
            None,
        ))
        .await?;
        Ok(started.thread.id)
    }

    pub(super) async fn submit_prompt(&self, thread_id: &str, prompt: &str) -> Result<Turn> {
        let revision = self
            .runtime
            .thread_snapshot(thread_id)
            .await?
            .model_route
            .context("thread missing frozen model route")?
            .revision;
        self.runtime
            .sessions()
            .submit_prompt_command(
                thread_id.to_owned(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: format!("input-{prompt}"),
                        text: prompt.to_owned(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        wait_for_terminal(&self.runtime, thread_id, Some(&format!("input-{prompt}"))).await
    }

    async fn run_root_code(
        &mut self,
        prompt: &str,
        call_id: &str,
        lua_body: &str,
        expected_output_marker: &str,
        child_report: Option<(&str, &str)>,
    ) -> Result<Value> {
        let step = self.next_root_step;
        let mut steps = vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                prompt,
                step,
                run_code_reply(call_id, lua_body),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                call_id,
                expected_output_marker,
                step + 1,
                root_text_reply("ok", call_id),
            ),
        ];
        if let Some((marker, report_call_id)) = child_report {
            steps.push(Step::agent_report(
                Protocol::ResponsesHttp,
                marker,
                step + 2,
                root_text_reply("child-report-ack", report_call_id),
            ));
        }
        self.next_root_step += steps.len();
        self.root_provider.extend_script(steps);
        let turn = match self.root_thread.clone() {
            None => {
                let thread = self
                    .start_thread(
                        ROOT_ACCOUNT,
                        ROOT_MODEL,
                        None,
                        DelegationMode::Automatic,
                        prompt,
                    )
                    .await?;
                self.root_thread = Some(thread.clone());
                wait_for_terminal(&self.runtime, &thread, Some(&format!("input-{prompt}"))).await?
            }
            // Reopening a cold thread also loads its journal. Keep that future
            // off the stack of the surrounding multi-stage scenario.
            Some(thread) => Box::pin(self.submit_prompt(&thread, prompt)).await?,
        };
        ensure!(
            matches!(turn.state, TurnState::Completed(_)),
            "root probe turn {prompt} did not complete: {:?}",
            turn.state
        );
        tool_receipt(&self.root_provider, call_id)
    }

    pub(super) async fn inspect_listed(&mut self, prompt: &str, call_id: &str) -> Result<String> {
        let lua = lua_inspect_candidate(self.target.account_id, self.target.model_id);
        let receipt = self
            .run_root_code(prompt, call_id, &lua, "profileIds", None)
            .await?;
        assert_candidate_listed(&receipt, self.target.account_id, self.target.model_id)
    }

    pub(super) async fn inspect_blocked(&mut self, prompt: &str, call_id: &str) -> Result<()> {
        let lua = lua_inspect_candidate(self.target.account_id, self.target.model_id);
        let receipt = self
            .run_root_code(prompt, call_id, &lua, NATIVE_QUOTA_ERROR, None)
            .await?;
        assert_candidate_blocked(&receipt, self.target.account_id, self.target.model_id)
    }

    pub(super) async fn try_spawn(
        &mut self,
        prompt: &str,
        call_id: &str,
        profile_id: &str,
        child_msg: &str,
        expected_output_marker: &str,
    ) -> Result<Value> {
        let lua = lua_try_spawn(profile_id, self.target, child_msg);
        self.run_root_code(prompt, call_id, &lua, expected_output_marker, None)
            .await
    }

    pub(super) async fn try_spawn_with_child_report(
        &mut self,
        prompt: &str,
        call_id: &str,
        profile_id: &str,
        child_msg: &str,
        child_report: (&str, &str),
    ) -> Result<Value> {
        let lua = lua_try_spawn(profile_id, self.target, child_msg);
        self.run_root_code(prompt, call_id, &lua, "agentId", Some(child_report))
            .await
    }

    pub(super) async fn wait_for_root_child_report(
        &self,
        child_id: &str,
        run_ref: &str,
        marker: &str,
    ) -> Result<()> {
        let root_thread = self
            .root_thread
            .as_deref()
            .context("root thread missing while waiting for child_report")?;
        let reader = self
            .runtime
            .sessions()
            .open_history_reader(root_thread, HISTORY_PROTOCOL_VERSION)
            .await?;
        let demand = HistoryDemand {
            max_rows: 128,
            max_bytes: 256 * 1024,
        };
        let waited = tokio::time::timeout(deadline(), async {
            let mut cut = reader.capture().await?;
            loop {
                let mut cursor = None;
                let mut states = Vec::new();
                loop {
                    let page = reader
                        .turns_page(Some(cut.clone()), cursor.clone(), demand)
                        .await?;
                    for entry in page.entries {
                        if let HistoryBusinessRowHead::Turn(head) = entry.head {
                            states.push(head.state);
                        }
                    }
                    let Some(next) = page.next else { break };
                    ensure!(
                        cursor.as_ref() != Some(&next),
                        "Turn cursor did not advance"
                    );
                    cursor = Some(next);
                }
                if let Some(failed) = states.iter().find(|state| {
                    matches!(
                        state,
                        HistoryTurnState::Cancelled
                            | HistoryTurnState::Failed
                            | HistoryTurnState::BudgetLimited
                    )
                }) {
                    anyhow::bail!("root thread {root_thread} hit non-completed turn: {failed:?}");
                }
                let all_completed = !states.is_empty()
                    && states
                        .iter()
                        .all(|state| *state == HistoryTurnState::Completed);
                let status = self.root_provider.live_status();
                if all_completed && status.consumed_steps == self.next_root_step {
                    ensure!(
                        status.rejected == 0 && status.remaining_optional,
                        "unexpected root fixture status after child_report: {status:?}"
                    );
                    return Ok::<_, anyhow::Error>(());
                }
                cut = reader.wait_changed(cut).await?;
            }
        })
        .await;
        reader.close().await;
        waited.with_context(|| {
            format!(
                "child_report wakeup for {child_id} ({run_ref}) did not settle on {root_thread}"
            )
        })??;
        assert_child_report_recorded(&self.root_provider, child_id, run_ref, marker)
    }

    pub(super) async fn finish(self, result: Result<()>) -> Result<()> {
        let shutdown = self.runtime.shutdown_runtime().await.map(|_| ());
        let root = self.root_provider.finish().await.map(|rows| rows.len());
        let usage = self.usage_provider.finish().await.map(|rows| rows.len());
        if let Err(error) = result {
            return Err(error.context(format!(
                "cleanup results: runtime={:?}; root_requests={root:?}; usage_requests={usage:?}",
                shutdown.as_ref().map(|_| ()),
            )));
        }
        shutdown.context("runtime shutdown failed")?;
        root.context("root fixture script failed")?;
        usage.context("usage fixture script failed")?;
        Ok(())
    }
}

fn build_target_account(target: QuotaTargetSpec, base_url: String) -> Result<AccountConfig> {
    let catalog = builtin_account_catalog()?;
    let preset = catalog
        .templates
        .iter()
        .find(|preset| preset.id.as_str() == target.template_id)
        .with_context(|| format!("missing builtin account template: {}", target.template_id))?;
    ensure!(
        preset.model_catalog.as_str() == target.expected_catalog,
        "template {} catalog changed: expected {}, got {}",
        target.template_id,
        target.expected_catalog,
        preset.model_catalog.as_str()
    );
    let mut account = preset.account.clone();
    ensure!(
        account.protocol.as_str() == target.expected_protocol,
        "template {} protocol changed: expected {}, got {}",
        target.template_id,
        target.expected_protocol,
        account.protocol.as_str()
    );
    let model = account
        .effective_catalog(None)?
        .into_iter()
        .find(|entry| entry.model.spec.metadata.model_id == target.model_id)
        .with_context(|| {
            format!(
                "template {} missing model {}",
                target.template_id, target.model_id
            )
        })?;
    let expected_transport = match target.expected_inference_path {
        "/v1/responses" => ModelTransportProfile::responses_http(),
        "/v1/chat/completions" => ModelTransportProfile::chat_completions_http(),
        other => anyhow::bail!("unsupported target inference path: {other}"),
    };
    let actual_transport = model.model.spec.binding.transport();
    ensure!(
        actual_transport.protocol == expected_transport.protocol
            && actual_transport.default_connection_mode
                == expected_transport.default_connection_mode,
        "model {} transport {:?} does not match {}",
        target.model_id,
        actual_transport,
        target.expected_inference_path
    );
    account.name = format!("Quota {}", target.template_id);
    account.base_url = base_url;
    account.bearer_token = None;
    account.bearer_token_env = None;
    Ok(account)
}

fn ensure_no_inline_credentials(home: &Path) -> Result<()> {
    let config_paths = ConfigPaths::from_config_dir(home);
    let config_file = config_paths.config_file();
    let doc: toml::Value = toml::from_str(&std::fs::read_to_string(config_file)?)?;
    if let Some(accounts) = doc
        .get("models")
        .and_then(|models| models.get("accounts"))
        .and_then(toml::Value::as_table)
    {
        for (id, entry) in accounts {
            ensure!(
                entry.get("bearer_token").is_none() && entry.get("bearerToken").is_none(),
                "isolated config.toml persisted inline bearer token for account {id}"
            );
        }
    }
    Ok(())
}

pub(super) async fn wait_for_terminal(
    runtime: &StudioRuntime,
    thread_id: &str,
    input_id: Option<&str>,
) -> Result<Turn> {
    let reader = runtime
        .sessions()
        .open_history_reader(thread_id, HISTORY_PROTOCOL_VERSION)
        .await?;
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let observed = tokio::time::timeout(deadline(), async {
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            loop {
                let page = reader
                    .turns_page(Some(cut.clone()), cursor.clone(), demand)
                    .await?;
                for entry in page.entries {
                    let HistoryBusinessRowHead::Turn(head) = entry.head else {
                        continue;
                    };
                    if !input_id.is_none_or(|want| head.input_id.as_deref() == Some(want))
                        || !matches!(
                            head.state,
                            HistoryTurnState::Completed
                                | HistoryTurnState::Cancelled
                                | HistoryTurnState::Failed
                                | HistoryTurnState::BudgetLimited
                        )
                    {
                        continue;
                    }
                    return runtime.sessions().read_history_turn(thread_id, head).await;
                }
                let Some(next) = page.next else { break };
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "Turn cursor did not advance"
                );
                cursor = Some(next);
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .with_context(|| format!("terminal Turn not observed for {thread_id}"))?;
    reader.close().await;
    observed
}

fn latest_user_text(body: &Value) -> Option<&str> {
    body.get("input")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .find_map(|item| {
            if item.get("role").and_then(Value::as_str) != Some("user") {
                return None;
            }
            let content = item.get("content")?;
            let text = content
                .as_str()
                .or_else(|| content.as_array()?.first()?.get("text")?.as_str())?;
            (!text.starts_with("[当前宿主事实：")).then_some(text)
        })
}

fn assert_child_report_recorded(
    server: &FixtureServer,
    child_id: &str,
    run_ref: &str,
    marker: &str,
) -> Result<()> {
    let expected_child = format!("childId={child_id}");
    let expected_run = format!("runRef={run_ref}");
    let matched = server.recorded().into_iter().rev().find(|request| {
        request.accepted
            && latest_user_text(&request.body).is_some_and(|text| {
                let Some(header) = text
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("[child_report] "))
                else {
                    return false;
                };
                let fields: Vec<&str> = header.split_whitespace().collect();
                fields.contains(&expected_child.as_str())
                    && fields.contains(&"outcome=completed")
                    && fields.contains(&"contentState=complete")
                    && text
                        .lines()
                        .take_while(|line| !line.is_empty())
                        .any(|line| line == expected_run)
                    && text.contains(marker)
            })
    });
    ensure!(
        matched.is_some(),
        "missing accepted [child_report] for {expected_child}, {expected_run}, outcome=completed, marker={marker}"
    );
    Ok(())
}

fn tool_receipt(server: &FixtureServer, call_id: &str) -> Result<Value> {
    for request in server.recorded().iter().rev() {
        if let Some(text) = pl_provider_fixture::observed_tool_output(&request.body, call_id) {
            return Ok(serde_json::from_str(&text)?);
        }
    }
    anyhow::bail!("missing recorded tool receipt for {call_id}")
}

fn assert_candidate_listed(receipt: &Value, account_id: &str, model_id: &str) -> Result<String> {
    ensure!(
        receipt["account"].is_object()
            && receipt["model"]["modelId"].as_str() == Some(model_id)
            && receipt["detail"]["status"].as_str() == Some("found")
            && receipt["detail"]["detail"]["available"].as_bool() == Some(true),
        "expected listed available candidate {account_id}/{model_id}: {receipt}"
    );
    receipt["account"]["profileIds"]
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("missing usable profileId for {account_id}: {receipt}"))
}

fn assert_candidate_blocked(receipt: &Value, account_id: &str, model_id: &str) -> Result<()> {
    ensure!(
        receipt["account"] == Value::Bool(false) && receipt["model"] == Value::Bool(false),
        "blocked candidate {account_id}/{model_id} leaked into list_delegation_models: {receipt}"
    );
    let detail = &receipt["detail"];
    ensure!(
        detail["status"].as_str() == Some("error")
            && detail["accountId"].as_str() == Some(account_id)
            && detail["modelId"].as_str() == Some(model_id)
            && detail["error"]["code"].as_str() == Some("unavailable")
            && detail["error"]["retryable"].as_bool() == Some(false)
            && detail["error"]["message"].as_str() == Some(NATIVE_QUOTA_ERROR),
        "expected quota-unavailable detail for {account_id}/{model_id}, got: {detail}"
    );
    Ok(())
}

pub(super) fn assert_spawn_quota_blocked(receipt: &Value) -> Result<()> {
    ensure!(
        receipt["ok"].as_bool() == Some(false)
            && receipt["error"]
                .as_str()
                .is_some_and(|message| message.contains(NATIVE_QUOTA_ERROR)),
        "expected spawn_agent quota rejection, got: {receipt}"
    );
    Ok(())
}

fn is_inference_path(path: &str) -> bool {
    let tail = CATALOG_PROVIDER_SUFFIXES
        .iter()
        .find_map(|suffix| {
            path.strip_prefix("/v1/")
                .and_then(|rest| rest.strip_prefix(suffix))
                .and_then(|rest| rest.strip_prefix('/'))
        })
        .or_else(|| path.strip_prefix("/v1/"));
    let Some(rest) = tail else {
        return false;
    };
    matches!(rest, "responses" | "chat/completions")
        || rest
            .strip_prefix("models/")
            .is_some_and(|action| !action.is_empty() && !action.contains('/'))
}

fn inference_requests(server: &FixtureServer) -> Vec<RecordedRequest> {
    server
        .recorded()
        .into_iter()
        .filter(|request| request.method == "POST" && is_inference_path(&request.path))
        .collect()
}

pub(super) fn assert_inference_requests(
    server: &FixtureServer,
    expected_count: usize,
    target: QuotaTargetSpec,
) -> Result<()> {
    let requests = inference_requests(server);
    ensure!(
        requests.len() == expected_count,
        "expected {expected_count} inference POST requests for {}, got {}: {:?}",
        target.model_id,
        requests.len(),
        requests
            .iter()
            .map(|row| (row.path.as_str(), row.body.get("model")))
            .collect::<Vec<_>>()
    );
    for request in &requests {
        ensure!(
            request.path == target.expected_inference_path,
            "inference request used unexpected route {}: expected {}",
            request.path,
            target.expected_inference_path
        );
        ensure!(
            request.body["model"].as_str() == Some(target.model_id),
            "inference request used unexpected model {:?}: expected {}",
            request.body.get("model"),
            target.model_id
        );
        if let Some(effort) = target.effort {
            let actual = request
                .body
                .get("reasoning_effort")
                .or_else(|| request.body.get("reasoning").and_then(|r| r.get("effort")))
                .and_then(Value::as_str);
            ensure!(
                actual == Some(effort),
                "inference request effort mismatch: expected {effort}, got {actual:?}"
            );
        }
    }
    Ok(())
}

pub(super) fn restriction_with_reason(
    observation: &AccountUsageObservation,
    reason: AccountQuotaRestrictionReason,
) -> Option<&AccountQuotaRestriction> {
    observation
        .quota_restrictions
        .iter()
        .find(|item| item.reason == reason)
}
