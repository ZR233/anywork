//! Opt-in Linux acceptance: a scripted local Native root calls the real model
//! tools against the OS user's existing agy login. No prompt is sent to agy.
//!
//! ANYWORK_AGY_MODELS_LIVE=1 cargo test --locked -p pl-studio-runtime \
//!   --test agy_models_live -- --ignored --nocapture
#![cfg(target_os = "linux")]

#[expect(dead_code, reason = "shared isolated runtime fixtures")]
mod support;

use anyhow::{Context, Result, ensure};
use pl_model::config::ModelUsdRates;
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::{
    AcpAccountUpdate, AgentBinding, AgentProfile, AgentWorkspaceMode, DelegationMode,
    DelegationModelDetails, DelegationModelList, DelegationModelResult, ThreadWorkspaceMode,
    UpdateAcpAccountRequest,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};
use support::Environment;

const NAME: &str = "agy live acceptance";
const ACCOUNT: &str = "agy-live-acceptance";
// One Program performs the real cold list and gets every result in batches.
// The selected accountId is copied from list, never constructed or printed.
const QUERY: &str = r#"--! wake_ms=-1
local list = tools.list_delegation_models{}
local account
for _, a in ipairs(list.accounts) do
  if a.accountName == "agy live acceptance" then account = a end
end
assert(account, "agy account missing")
local details, batch = {}, {}
for _, model in ipairs(account.models) do
  table.insert(batch, {accountId=account.accountId, modelId=model.modelId})
  if #batch == 10 then
    table.insert(details, tools.get_delegation_models{models=batch})
    batch = {}
  end
end
if #batch > 0 then table.insert(details, tools.get_delegation_models{models=batch}) end
return {list=list, details=details, profiles=tools.list_agent_profiles{}}"#;

fn cache(home: &Path) -> Result<Value> {
    let files = std::fs::read_dir(home.join("data/acp-config-cache"))?
        .collect::<std::io::Result<Vec<_>>>()?;
    ensure!(files.len() == 1, "expected one ACP cache file");
    Ok(serde_json::from_slice(&std::fs::read(files[0].path())?)?)
}

fn known(id: &str) -> Option<bool> {
    if ["gemini-pro-orchestrator", "gemini-pro-orchestrator-neon"].contains(&id) {
        return Some(true);
    }
    for base in [
        "gemini-4-neon",
        "gemini-helium",
        "gemini-4-hydrogen",
        "gemini-4-carbon",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
    ] {
        if id == base
            || id
                .strip_prefix(base)
                .is_some_and(|suffix| ["-low", "-medium", "-high", "-xhigh"].contains(&suffix))
        {
            return Some(false);
        }
    }
    None
}

fn check(provider: &pl_provider_fixture::FixtureServer, call: &str) -> Result<DelegationModelList> {
    let receipt = support::receipt(provider, call)?;
    let list: DelegationModelList = serde_json::from_value(receipt["list"].clone())?;
    let account = list
        .accounts
        .iter()
        .find(|a| a.account_name == NAME)
        .context("agy account missing from tool result")?;
    let [profile_id] = account.profile_ids.as_slice() else {
        anyhow::bail!("expected one agy execution entry without a user preset");
    };
    let profiles: Vec<AgentProfile> =
        serde_json::from_value(receipt["profiles"]["profiles"].clone())?;
    let profile = profiles
        .iter()
        .find(|profile| &profile.definition.definition_id == profile_id)
        .context("agy execution entry is missing from list_agent_profiles")?;
    ensure!(
        profile.enabled
            && profile.workspace_mode == AgentWorkspaceMode::Directory
            && matches!(&profile.binding, AgentBinding::Acp(binding) if binding.account_id == ACCOUNT),
        "agy execution entry must be a directory bound to the configured account"
    );
    ensure!(
        account
            .models
            .iter()
            .any(|model| model.model_id == "gemini-helium"),
        "agy did not return gemini-helium"
    );
    let batches: Vec<DelegationModelDetails> = serde_json::from_value(receipt["details"].clone())?;
    let results: Vec<_> = batches
        .into_iter()
        .flat_map(|batch| batch.results)
        .collect();
    ensure!(
        results.len() == account.models.len(),
        "incomplete get results"
    );
    let mut priced = 0;
    for (model, result) in account.models.iter().zip(results) {
        let DelegationModelResult::Found {
            account_id,
            model_id,
            detail,
        } = result
        else {
            anyhow::bail!("model details failed");
        };
        ensure!(
            account_id == account.account_id && model_id == model.model_id && detail.available,
            "model detail identity or availability differs"
        );
        ensure!(
            detail
                .descriptor
                .reasoning
                .as_ref()
                .map(|r| r.candidates.as_slice())
                .unwrap_or(&[])
                == model.reasoning_efforts.as_slice(),
            "effort mismatch"
        );
        let quote = detail.official_usd_price.map(ModelUsdRates::from);
        let components = detail.composite_reference_usd_price.map(|value| {
            (
                value.planner.map(ModelUsdRates::from),
                value.executor.map(ModelUsdRates::from),
            )
        });
        let listed_components = model
            .composite_reference_usd_per_mtok
            .as_ref()
            .map(|value| (value.planner, value.executor));
        ensure!(
            model.reference_usd_per_mtok == quote && listed_components == components,
            "list/get prices differ"
        );
        if let Some(composite) = known(&model.model_id) {
            if composite {
                ensure!(
                    listed_components.is_some_and(|(p, e)| p.is_some() && e.is_some()),
                    "known agy composite lacks component prices"
                );
            } else {
                ensure!(quote.is_some(), "known agy base/effort model lacks a price");
            }
            priced += 1;
            let efforts: Vec<_> = model
                .reasoning_efforts
                .iter()
                .map(|effort| {
                    if ["low", "medium", "high", "xhigh"].contains(&effort.as_str()) {
                        effort.as_str()
                    } else {
                        "[redacted]"
                    }
                })
                .collect();
            eprintln!(
                "model={} efforts={:?} reference={:?} composite={:?}",
                model.model_id, efforts, quote, listed_components
            );
        }
    }
    ensure!(priced > 0, "no known agy model has a verified price");
    Ok(list)
}

#[tokio::test]
#[ignore = "requires explicit opt-in and the Linux user's existing agy login"]
async fn agy_discovery_details_and_restart_cache() -> Result<()> {
    ensure!(
        std::env::var("ANYWORK_AGY_MODELS_LIVE").as_deref() == Ok("1"),
        "set ANYWORK_AGY_MODELS_LIVE=1 to authorize this live test"
    );
    let mut steps = Vec::new();
    for (prompt, call) in [("cold", "cold-models"), ("restart", "restart-models")] {
        steps.push(support::prompt_step(
            prompt,
            steps.len(),
            support::tool_reply("run_code", call, json!({"input": QUERY})),
        ));
        steps.push(Step::tool_output(
            Protocol::ResponsesHttp,
            call,
            "accounts",
            steps.len(),
            support::text_reply("done", prompt),
        ));
    }
    let mut env = Environment::new(steps, vec![]).await?;
    let result = async {
        env.runtime.accounts().save_acp(UpdateAcpAccountRequest {
            operation_id: "save-agy-live".into(),
            expected_document_revision: None,
            account: AcpAccountUpdate {
                account_id: ACCOUNT.into(),
                name: NAME.into(),
                enabled: true,
                command: Some("agy".into()),
                args: Some(vec!["acp".into()]),
                template: None,
                env: BTreeMap::new(),
                billing_policy: None,
            },
        })?;
        ensure!(
            !env.home.join("data/acp-config-cache").exists(),
            "cache is not cold"
        );
        let started = env
            .start_with_delegation(
                ThreadWorkspaceMode::Local,
                "cold",
                DelegationMode::Automatic,
            )
            .await?;
        support::completed(&env, &started.thread.id, "cold").await?;
        let first = check(&env.root_provider, "cold-models")?;
        let before = cache(&env.home)?;
        ensure!(
            before["configuration"]["observation"]["observationId"].is_string()
                && before["probeIds"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty()),
            "missing cold probe evidence"
        );

        env.restart().await?;
        let started = env
            .start_with_delegation(
                ThreadWorkspaceMode::Local,
                "restart",
                DelegationMode::Automatic,
            )
            .await?;
        support::completed(&env, &started.thread.id, "restart").await?;
        let second = check(&env.root_provider, "restart-models")?;
        let after = cache(&env.home)?;
        ensure!(
            before["probeIds"] == after["probeIds"]
                && before["configuration"]["observation"]["observationId"]
                    == after["configuration"]["observation"]["observationId"],
            "restart list performed a new probe"
        );
        let first = first
            .accounts
            .iter()
            .find(|a| a.account_name == NAME)
            .context("cold agy group")?;
        let second = second
            .accounts
            .iter()
            .find(|a| a.account_name == NAME)
            .context("restarted agy group")?;
        ensure!(
            first.account_id == second.account_id
                && first.profile_ids == second.profile_ids
                && first.models == second.models,
            "restarted agy candidate identities or models changed"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}
