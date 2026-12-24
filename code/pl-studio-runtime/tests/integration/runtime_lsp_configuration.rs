//! Real Thread catalog publication, beyond the registry/host-binding tests in pl-tool.
use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Reply, Step};
use pl_studio_runtime::ThreadWorkspaceMode;
use pl_studio_runtime::observation::LatestObservation;
use pl_studio_runtime::{
    StudioLspServerState, StudioLspStateSnapshot, StudioThreadLspStateSnapshot,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use support::{Environment, program_reply, prompt_step, receipt, text_reply, tool_reply};
use support::{completed, submit};

const REPAIR_PATH: &str = ".anywork/lsp/fixture.toml";
const CATALOG_ATTEMPTS: usize = 16;

fn fixture_configuration() -> Result<String> {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("crate parent")?
        .join("pl-tool/tests/support/lsp_fixture.py");
    ensure!(fixture.is_file(), "missing shared LSP peer: {fixture:?}");
    Ok(format!(
        "schema_version = 1\nid = 'fixture'\ncommand = 'python3'\n\
         args = {}\nlanguage_ids = ['fixture']\nextensions = ['fixture']\n\
         operations = ['hover']\n",
        serde_json::to_string(&[
            "-u".to_owned(),
            fixture.display().to_string(),
            "{workspaceRoot}/lsp-requests.jsonl".to_owned(),
        ])?
    ))
}

fn after(steps: &mut Vec<Step>, call: &str, marker: &str, reply: Reply) {
    steps.push(Step::tool_output(
        Protocol::ResponsesHttp,
        call,
        marker,
        steps.len(),
        reply,
    ));
}

fn script(configuration: &str, shell: bool) -> Vec<Step> {
    let mut steps = vec![
        prompt_step(
            "plain",
            0,
            text_reply("ordinary conversation works", "plain"),
        ),
        prompt_step(
            "inspect failure",
            1,
            tool_reply("api", "failed-discovery", json!({"query":"lsp"})),
        ),
    ];
    after(
        &mut steps,
        "failed-discovery",
        "lsp_status",
        program_reply("lsp_status", "failed-status", json!({})),
    );
    after(
        &mut steps,
        "failed-status",
        "failed",
        program_reply(
            "exec",
            "ordinary-stat",
            json!({"purpose":"验证工作区文件及语言服务环境","command":"test -f tracked.txt && printf tracked-ok"}),
        ),
    );
    after(
        &mut steps,
        "ordinary-stat",
        "tracked-ok",
        text_reply("failure is isolated", "inspected"),
    );
    let repair = if shell {
        program_reply(
            "exec",
            "repair-file",
            json!({"purpose":"验证工作区文件及语言服务环境","command":format!(
                "python3 - <<'PY'\nfrom pathlib import Path\nPath({}).write_text({})\nprint({})\nPY",
                serde_json::to_string(REPAIR_PATH).unwrap(),
                serde_json::to_string(configuration).unwrap(),
                serde_json::to_string(REPAIR_PATH).unwrap(),
            )}),
        )
    } else {
        let added = configuration
            .lines()
            .map(|line| format!("+{line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let patch = format!(
            "*** Begin Patch\n*** Delete File: {REPAIR_PATH}\n*** Add File: {REPAIR_PATH}\n{added}\n*** End Patch"
        );
        program_reply("apply_patch", "repair-file", json!(patch))
    };
    steps.push(prompt_step("repair configuration", steps.len(), repair));
    after(
        &mut steps,
        "repair-file",
        REPAIR_PATH,
        text_reply("configuration repaired", "repaired"),
    );

    // The published LSP Ready event is not a catalog-installation barrier. Observe the
    // actual Thread directory on bounded model round trips, not by guessing a sleep.
    // Unused alternatives can be skipped, but the test must observe a successful probe.
    for attempt in 0..CATALOG_ATTEMPTS {
        let prompt = format!("inspect repaired catalog {attempt}");
        let call = format!("repaired-discovery-{attempt}");
        steps.push(
            prompt_step(
                &prompt,
                steps.len(),
                tool_reply("api", &call, json!({"query":"lsp"})),
            )
            .optional(),
        );
        steps.push(
            Step::tool_output(
                Protocol::ResponsesHttp,
                &call,
                "lsp_status",
                steps.len(),
                text_reply("catalog observed", &format!("catalog-{attempt}")),
            )
            .optional(),
        );
    }
    steps.push(prompt_step(
        "query repaired server",
        steps.len(),
        tool_reply(
            "api",
            "select-repaired-tools",
            json!({"full":true,"ids":["lsp_status","lsp_capabilities","lsp_query"]}),
        ),
    ));
    after(
        &mut steps,
        "select-repaired-tools",
        "lsp_query",
        program_reply("lsp_status", "mixed-status", json!({})),
    );
    after(
        &mut steps,
        "mixed-status",
        "ready",
        program_reply("lsp_capabilities", "healthy-capabilities", json!({})),
    );
    after(
        &mut steps,
        "healthy-capabilities",
        "fixture",
        program_reply(
            "lsp_query",
            "real-hover",
            json!({
                "languageId":"fixture","operation":"hover",
                "filePath":"source.fixture","line":2,"character":3
            }),
        ),
    );
    after(
        &mut steps,
        "real-hover",
        "fixture hover",
        text_reply("semantic query works", "queried"),
    );
    steps
}

fn has_state(snapshot: &StudioLspStateSnapshot, project_id: &str, id: &str, ready: bool) -> bool {
    snapshot.state.value().is_some_and(|health| {
        health
            .workspaces
            .iter()
            .filter(|workspace| {
                workspace
                    .project_ids
                    .iter()
                    .any(|owner| owner == project_id)
            })
            .flat_map(|workspace| &workspace.servers)
            .any(|server| {
                server.id == id
                    && if ready {
                        matches!(server.state, StudioLspServerState::Available(_))
                    } else {
                        matches!(server.state, StudioLspServerState::Unavailable(_))
                    }
            })
    })
}

async fn wait_lsp(
    subscription: &LatestObservation<StudioLspStateSnapshot>,
    project_id: &str,
    id: &str,
    ready: bool,
) -> Result<()> {
    // The caller's one watchdog covers every event, including unrelated transitions.
    loop {
        let snapshot = subscription
            .next()
            .await?
            .context("LSP observation closed")?
            .value;
        if has_state(&snapshot, project_id, id, ready) {
            return Ok(());
        }
    }
}

async fn wait_lsp_revision(
    subscription: &LatestObservation<StudioLspStateSnapshot>,
    project_id: &str,
    id: &str,
    after_revision: u64,
) -> Result<()> {
    loop {
        let snapshot = subscription
            .next()
            .await?
            .context("LSP observation closed")?
            .value;
        if snapshot.state.revision() > after_revision && has_state(&snapshot, project_id, id, true)
        {
            return Ok(());
        }
    }
}

async fn wait_thread_lsp(
    subscription: &LatestObservation<StudioThreadLspStateSnapshot>,
    expected_ids: &[&str],
) -> Result<StudioThreadLspStateSnapshot> {
    loop {
        let snapshot = subscription
            .next()
            .await?
            .context("Thread LSP observation closed")?
            .value;
        if snapshot.binding_id.is_some() {
            let mut actual = snapshot
                .servers
                .iter()
                .map(|server| server.id.as_str())
                .collect::<Vec<_>>();
            actual.sort_unstable();
            let mut expected = expected_ids.to_vec();
            expected.sort_unstable();
            if actual == expected {
                return Ok(snapshot);
            }
        }
    }
}

fn tool_ids(env: &Environment, call: &str) -> Result<Vec<String>> {
    let result = receipt(&env.root_provider, call)?;
    ensure!(
        result.get("nextCursor").is_some_and(Value::is_null),
        "narrow LSP search returned another page: {result}"
    );
    result["tools"]
        .as_array()
        .context("actual discovery candidates")?
        .iter()
        .map(|candidate| {
            candidate["id"]
                .as_str()
                .map(str::to_owned)
                .context("candidate id")
        })
        .collect()
}

fn server<'a>(status: &'a Value, id: &str) -> Result<&'a Value> {
    status["servers"]
        .as_array()
        .context("status servers")?
        .iter()
        .find(|server| server["id"] == id)
        .with_context(|| format!("status did not expose {id}: {status}"))
}

#[tokio::test]
async fn failed_lsp_configuration_isolated_and_repaired_in_the_same_real_thread() -> Result<()> {
    configuration_journey(false).await
}

#[tokio::test]
async fn shell_configuration_publishes_servers_and_tools_in_the_same_real_thread() -> Result<()> {
    configuration_journey(true).await
}

async fn configuration_journey(shell: bool) -> Result<()> {
    let deadline = support::integration_test_deadline()?;
    let mut configuration = fixture_configuration()?;
    if shell {
        configuration.push_str("[env]\nLSP_FIXTURE_INDEX_UNTIL_HOVER = '1'\n");
    }
    let env = Environment::new(script(&configuration, shell), Vec::new()).await?;
    let observed = tokio::time::timeout(deadline, async {
        let directory = env.repo.join(".anywork/lsp");
        std::fs::create_dir_all(&directory)?;
        if !shell {
            std::fs::write(env.repo.join(REPAIR_PATH), "schema_version = [broken TOML")?;
        }
        std::fs::write(
            directory.join("missing.toml"),
            "schema_version = 1\nid = 'missing'\n\
             command = 'anywork-integration-nonexistent-lsp-program'\n\
             language_ids = ['missing']\nextensions = ['missing']\n",
        )?;
        std::fs::write(env.repo.join("source.fixture"), "line one\nline two\n")?;
        let mut events = env.runtime.lsp().observe(Default::default());
        // Do not configure/probe the registry directly: Thread assembly owns discovery.
        let started = env.start(ThreadWorkspaceMode::Local, "plain").await?;
        let thread = &started.thread.id;
        ensure!(PathBuf::from(&started.thread.workspace_path) == env.repo);
        completed(&env, thread, "plain").await?;
        if !shell {
            wait_lsp(&events, &env.project.id, "fixture", false).await?;
        }
        // A fresh subscription includes the latest baseline even if both failures coalesced.
        events = env.runtime.lsp().observe(Default::default());
        wait_lsp(&events, &env.project.id, "missing", false).await?;
        let thread_lsp = env
            .runtime
            .lsp()
            .observe_thread(thread.clone(), Default::default())
            .await?;
        let failed_ids: &[&str] = if shell {
            &["missing"]
        } else {
            &["fixture", "missing"]
        };
        let association = wait_thread_lsp(&thread_lsp, failed_ids).await?;
        ensure!(association.thread_id == *thread);
        ensure!(
            association
                .binding_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
        );
        ensure!(association.revision > 0);

        submit(&env, thread, "inspect failure").await?;
        ensure!(tool_ids(&env, "failed-discovery")? == ["lsp_status"]);
        let status = receipt(&env.root_provider, "failed-status")?;
        ensure!(
            PathBuf::from(status["workspaceRoot"].as_str().context("status root")?) == env.repo
        );
        for &id in failed_ids {
            let failed = server(&status, id)?;
            ensure!(failed["phase"] == "failed", "{failed}");
            ensure!(
                ["message", "lastError"]
                    .iter()
                    .any(|field| failed[*field].as_str().is_some_and(|text| !text.is_empty())),
                "failure must be actionable: {failed}"
            );
            ensure!(
                failed["configurationPath"]
                    .as_str()
                    .is_some_and(|path| Path::new(path) == directory.join(format!("{id}.toml"))),
                "failure must identify its source: {failed}"
            );
        }
        ensure!(support::tool_output(&env.root_provider, "ordinary-stat")?.contains("tracked-ok"));

        // Real file and shell writes must trigger reloading; no test-owned registry refresh,
        // runtime restart, new Thread or explicit GUI reload is allowed here.
        events = env.runtime.lsp().observe(Default::default());
        submit(&env, thread, "repair configuration").await?;
        ensure!(std::fs::read_to_string(env.repo.join(REPAIR_PATH))? == configuration);
        wait_lsp(&events, &env.project.id, "fixture", true).await?;
        let published = wait_thread_lsp(&thread_lsp, &["fixture", "missing"]).await?;
        ensure!(published.binding_id == association.binding_id);
        let expected = ["lsp_capabilities", "lsp_query", "lsp_status"];
        let mut recovered = false;
        for attempt in 0..CATALOG_ATTEMPTS {
            submit(&env, thread, &format!("inspect repaired catalog {attempt}")).await?;
            let mut actual = tool_ids(&env, &format!("repaired-discovery-{attempt}"))?;
            actual.sort();
            if actual == expected {
                recovered = true;
                break;
            }
            ensure!(
                actual == ["lsp_status"],
                "unexpected LSP catalog: {actual:?}"
            );
        }
        ensure!(
            recovered,
            "healthy server never reached the actual Thread tool catalog"
        );
        submit(&env, thread, "query repaired server").await?;
        let mixed = receipt(&env.root_provider, "mixed-status")?;
        ensure!(server(&mixed, "fixture")?["phase"] == "ready");
        ensure!(server(&mixed, "missing")?["phase"] == "failed");
        let capabilities = receipt(&env.root_provider, "healthy-capabilities")?;
        let healthy = capabilities["servers"]
            .as_array()
            .context("healthy capabilities")?;
        ensure!(healthy.len() == 1 && healthy[0]["id"] == "fixture" && healthy[0]["ready"] == true);
        let hover = receipt(&env.root_provider, "real-hover")?;
        ensure!(
            hover["success"] == true
                && hover["operation"] == "hover"
                && hover["serverId"] == "fixture"
        );
        ensure!(
            hover["result"]
                .as_str()
                .is_some_and(|text| text.contains("fixture hover"))
        );

        let binding = association
            .binding_id
            .clone()
            .context("current Thread LSP binding ID")?;
        let before_reset_revision = env.runtime.lsp().read_state().await.state.revision();
        let reset_events = env.runtime.lsp().observe(Default::default());
        let reset = env
            .runtime
            .lsp()
            .reset_thread_server(pl_studio_runtime::ThreadLspResetRequest {
                thread_id: thread.clone(),
                binding_id: binding.clone(),
                server_id: "fixture".into(),
            })
            .await?;
        ensure!(reset.binding_id.as_deref() == Some(binding.as_str()));
        ensure!(
            reset
                .servers
                .iter()
                .map(|server| server.id.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                == ["fixture", "missing"].into_iter().collect()
        );
        ensure!(
            reset
                .servers
                .iter()
                .find(|server| server.id == "missing")
                .is_some_and(|server| server.phase == "failed"),
            "reset of fixture must not reset the neighboring missing server"
        );
        wait_lsp_revision(
            &reset_events,
            &env.project.id,
            "fixture",
            before_reset_revision,
        )
        .await?;
        let after_reset = env.runtime.lsp().read_thread_state(thread).await?;
        ensure!(after_reset.binding_id.as_deref() == Some(binding.as_str()));
        ensure!(
            after_reset
                .servers
                .iter()
                .find(|server| server.id == "missing")
                .is_some_and(|server| server.phase == "failed"),
            "neighboring server state must remain in the Thread projection"
        );

        // Inspect the exact discovery receipt on the model wire as well as the real LSP exchange.
        let requests = env.root_provider.recorded();
        let first = requests.first().context("initial provider request")?;
        let last = requests.last().context("repaired provider request")?;
        let notice = "LSP available for fixture";
        ensure!(!first.body["input"].to_string().contains(notice));
        let input = last.body["input"].to_string();
        ensure!(
            input.matches(notice).count() == 1,
            "expected one LSP availability update"
        );
        ensure!(!input.contains("LSP available for missing"));
        let before_hover = requests.iter().rev().nth(1).context("before hover")?;
        ensure!(
            before_hover.body["input"].to_string().contains(notice) != shell,
            "a reporting server should wait for idle, a silent server should advertise availability"
        );
        ensure!(input.contains("For code navigation, prefer lsp_query"));
        ensure!(
            last.body["input"]
                .as_array()
                .context("wire input")?
                .starts_with(
                    first.body["input"]
                        .as_array()
                        .context("initial wire input")?
                ),
            "capability delivery must preserve the observed input prefix"
        );
        ensure!(
            requests
                .iter()
                .all(|r| r.body["tools"] == first.body["tools"])
        );
        ensure!(
            requests.iter().any(|request| {
                pl_provider_fixture::callable_tool_names(&request.body)
                    .iter()
                    .any(|name| name == "lsp_query")
            }),
            "selected LSP declaration/binding never reached the provider"
        );
        let messages = std::fs::read_to_string(env.repo.join("lsp-requests.jsonl"))?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ensure!(
            messages
                .iter()
                .any(|message| message["method"] == "initialized")
        );
        ensure!(
            messages
                .iter()
                .any(|message| message["method"] == "textDocument/hover")
        );
        Ok(())
    })
    .await
    .context("real Thread LSP journey exceeded integration watchdog")
    .and_then(|result| result);
    // Cleanup runs after assertions, model failures and timeout alike.
    env.finish(observed).await
}
