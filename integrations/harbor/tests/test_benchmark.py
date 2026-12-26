import argparse
import json
import shutil
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from harbor.models.job.config import DatasetConfig
from harbor.models.trial.config import TaskConfig
from harbor.utils.env import resolve_env_vars

from anywork_harbor.benchmark import (
    atomic_json,
    dataset_tasks,
    digest_object,
    job_config,
    main,
    resolve_task_sources,
    run_plan,
    validate_plan,
)
from anywork_harbor.costs import summarize_costs
from anywork_harbor.errors import ERROR_POLICY
from anywork_harbor.render_profile import load_profile, render_profile
from anywork_harbor.summarize import aggregate, paired_bootstrap, purpose_usage, quantile

ROOT = Path(__file__).resolve().parents[1]


def test_profile_fixed_routes_preserve_capabilities_and_cold_hot_share_catalog():
    original = load_profile(ROOT / "profiles/fixture.toml")
    original["models"]["routes"] = {"explorer": {"account_id": "other", "model_id": "other"}}
    fixed = render_profile(original, "B", "fixture", "vendor/harbor-fixture", None)
    assert set(fixed["mode_model_routes"]) == {"mode.auto"}
    assert all(
        route == {"account_id": "fixture", "model_id": "vendor/harbor-fixture"}
        for route in [*fixed["mode_model_routes"].values(), *fixed["models"]["routes"].values()]
    )
    cold = render_profile(original, "C", "fixture", "vendor/harbor-fixture", None)
    hot = render_profile(original, "D", "fixture", "vendor/harbor-fixture", None)
    assert cold == hot
    assert cold["models"]["accounts"] == original["models"]["accounts"]
    assert cold["delegation"]["mode"] == "automatic"
    assert cold["runtime"]["tool_capabilities"]["mcp"] is False
    assert cold["skills"]["auto_learn"] is False


def test_report_denominators_unknown_cost_and_no_success():
    plan = {"slots": [1, 2, 3, 4], "passThreshold": 1}
    records = [
        {
            "rewardValid": True,
            "reward": 1,
            "cliCompleted": True,
            "costComplete": True,
            "costUsd": 2,
            "knownCostUsd": 2,
            "timing": {"agentWallMs": 10, "harborAgentMs": 20},
        },
        {"rewardValid": True, "reward": 0, "costComplete": True, "costUsd": 3, "knownCostUsd": 3},
        {
            "rewardValid": False,
            "reward": 1,
            "costComplete": False,
            "costUsd": None,
            "knownCostUsd": 0.5,
            "timedOut": True,
        },
    ]
    for record, amount in zip(records, ("2", "3", "0.5")):
        dimension = {
            "incomplete": not record["costComplete"],
            "knownCalls": 1,
            "zeroCalls": 0,
            "unknownCalls": int(not record["costComplete"]),
            "estimatedCosts": [{"currency": "USD", "amount": amount}],
            "confirmedCosts": [],
            "cacheSavings": [],
        }
        record["costs"] = summarize_costs({"standard": dimension})
    summary = aggregate(plan, records)
    assert (summary["planned"], summary["scheduled"], summary["valid"], summary["invalid"]) == (
        4,
        3,
        2,
        1,
    )
    assert summary["validRewardMean"] == 0.5
    assert summary["deliveryRate"] == 1 / 3
    assert summary["knownCostUsd"] == "5.5"
    assert summary["costUsd"] is None
    assert summary["costPerSuccess"] is None
    assert summary["latency"]["agentWallMs"] == {"n": 1, "p50": 10, "p95": 10}
    summary = aggregate(plan, records[1:])
    assert summary["costPerSuccessStatus"] == "notApplicable"


def test_task_level_bootstrap_aggregates_repeats_and_is_reproducible():
    records = [
        {"taskId": task, "variant": variant, "rewardValid": True, "reward": reward}
        for task in ("one", "two")
        for variant, reward in (("B", 0), ("C", 1))
        for _ in range(3)
    ]
    comparison = paired_bootstrap(records, "B", "C", 1)
    assert comparison["nTasks"] == 2
    assert comparison["interval95"] == [1, 1]
    assert not comparison["stableConclusionAllowed"]
    assert quantile([1, 3], 0.95) == 2.9


@pytest.mark.parametrize("env_name", [None, "BENCHMARK_ACCESS"])
def test_generated_jobs_keep_error_policy_and_credential_references(
    tmp_path, monkeypatch, env_name
):
    secret = "synthetic-environment-value"
    if env_name:
        monkeypatch.setenv(env_name, secret)
    plan = {
        "tasks": [{"id": "task", "path": str(ROOT / "fixtures/tasks/file-task")}],
        "envNames": [env_name] if env_name else [],
        "binaryPath": "/binary",
        "profiles": {"B": {"path": "/config"}},
        "model": "vendor/model",
        "skipModelParsing": True,
        "accountId": "fixture",
        "mode": "mode.auto",
        "maxModelSteps": None,
        "effort": None,
        "skills": [],
        "suite": "smoke",
    }
    config = job_config(plan, {"variant": "B", "taskId": "task"}, tmp_path, "test")
    assert config.n_attempts == config.n_concurrent_trials == 1
    assert config.retry.max_retries == 0
    assert {
        key: value.model_dump() for key, value in config.override_error_policy.items()
    } == ERROR_POLICY
    assert secret not in config.model_dump_json()
    if env_name:
        assert config.agents[0].env == {env_name: f"${{{env_name}}}"}
        assert resolve_env_vars(config.agents[0].env) == {env_name: secret}


async def test_interrupted_admission_is_not_automatically_retried(tmp_path, monkeypatch):
    plan = {"schemaVersion": 1, "slots": [{"slotId": "slot"}], "costStopUsd": 10}
    plan["hash"] = digest_object(plan)
    monkeypatch.setattr("anywork_harbor.benchmark.validate_plan", lambda path: plan)
    output = tmp_path / "run"
    output.mkdir()
    atomic_json(
        output / "checkpoint.json",
        {
            "planHash": plan["hash"],
            "slots": {"slot": {"status": "started", "attemptId": "original"}},
        },
    )
    await run_plan(
        argparse.Namespace(
            plan=tmp_path / "plan.json", output=output, cost_stop_usd=10, wall_budget_sec=None
        )
    )
    state = json.loads((output / "checkpoint.json").read_text())
    assert state["slots"]["slot"]["status"] == "interrupted"
    assert state["slots"]["slot"]["attemptId"] == "original"
    assert state["slots"]["slot"]["costUsd"] is None
    assert state["stopReason"] == "interruptedTrialRequiresCleanupAndCostReconciliation"


def test_purpose_groups_preserve_auxiliary_calls_once_and_unknown_values(archive):
    from anywork_harbor.artifacts import read_and_validate_run_artifacts

    groups = purpose_usage(read_and_validate_run_artifacts(archive))
    assert sum(group["inferenceCount"] for group in groups) == 2
    assert sum(group["totals"]["inputTokens"] for group in groups) == 140
    auxiliary = next(group for group in groups if group["auxiliary"])
    assert auxiliary["purpose"] == "title"
    assert auxiliary["totals"]["inputTokens"] == 100


def test_corrupt_harbor_result_is_retained_as_unknown_cost(tmp_path):
    from anywork_harbor.summarize import read_trial

    result = tmp_path / "result.json"
    result.write_text('{"broken":')
    record = read_trial(result, {}, {})
    assert record["artifactValidation"] == "failed"
    assert not record["rewardValid"]
    assert record["costUsd"] is None
    assert record["invalidReason"] == ["unreadableTrialArtifacts"]


async def test_budget_stop_uses_exact_standard_decimal_not_actual(tmp_path, monkeypatch):
    plan = {"schemaVersion": 1, "slots": [{"slotId": "next"}], "costStopUsd": "0.3"}
    plan["hash"] = digest_object(plan)
    monkeypatch.setattr("anywork_harbor.benchmark.validate_plan", lambda path: plan)
    output = tmp_path / "run"
    output.mkdir()
    atomic_json(
        output / "checkpoint.json",
        {
            "planHash": plan["hash"],
            "slots": {
                str(i): {
                    "status": "terminal",
                    "costComplete": True,
                    "costUsd": amount,
                    "actualCostUsd": "0",
                }
                for i, amount in enumerate(("0.1", "0.2"))
            },
        },
    )
    await run_plan(
        argparse.Namespace(
            plan=tmp_path / "plan.json", output=output, cost_stop_usd="0.3", wall_budget_sec=None
        )
    )
    checkpoint = json.loads((output / "checkpoint.json").read_text())
    assert checkpoint["stopReason"] == "costStopReached"
    assert "next" not in checkpoint["slots"]


async def test_resolve_only_selected_package_preserving_suite_index(tmp_path, monkeypatch):
    selected = TaskConfig(name="suite/wanted")
    cache = AsyncMock(return_value={selected.get_task_id(): SimpleNamespace(path=tmp_path)})
    monkeypatch.setattr("anywork_harbor.benchmark.JobPlan.cache_tasks", cache)
    configs = [TaskConfig(name="suite/skipped"), selected]
    sources = await resolve_task_sources(configs, "full", ["suite/wanted"])
    cache.assert_awaited_once_with([selected])
    assert sources == [(1, selected, tmp_path)]


POSTHOG = "snorkel-ai/posthog-feat-personhog-writer-add"
POSTHOG_REF = "sha256:71d4206f6238f103aa08577e5f7b0156efcf581346ec85449def1721c787e9fa"


KUBERNETES = "abundant/kubernetes-rust-rewrite"
KUBERNETES_REF = "sha256:50e26d6df74c065b03cbdbff3a270408161ef957ef86e1d0ac0a370083a8e21a"


@pytest.mark.parametrize("name,ref,workspace,cargo,timeout,verifier", [
    (POSTHOG, POSTHOG_REF, "/repo/posthog", "rust/Cargo.toml", 7200, 1800),
    (KUBERNETES, KUBERNETES_REF, "/app", "Cargo.toml", 36000, 1800),
])
def test_dev_preserves_package_prompt_and_limits_for_both_agents(
    tmp_path, monkeypatch, name, ref, workspace, cargo, timeout, verifier
):
    package = TaskConfig(name=name, ref=ref)
    source = tmp_path / "source"
    shutil.copytree(ROOT / "fixtures/tasks/file-task", source)
    (source / "task.toml").write_text(
        f'[task]\nname = "{name}"\n[agent]\ntimeout_sec = {timeout}\n[verifier]\ntimeout_sec = {verifier}\n'
    )
    prompt = "Keep the official task unchanged.\n"
    (source / "instruction.md").write_text(prompt)

    async def resolve(dataset):
        if dataset.name == "abundant/swe-marathon":
            assert dataset.version == "2" and dataset.task_names == [KUBERNETES]
            return [TaskConfig(name=KUBERNETES, ref=KUBERNETES_REF)]
        assert dataset.name == "snorkel-ai/senior-swe-bench-v2026.06"
        assert dataset.version == "v2026.06.2" and dataset.task_names == [POSTHOG]
        return [TaskConfig(name=POSTHOG, ref=POSTHOG_REF)]

    monkeypatch.setattr(DatasetConfig, "get_task_configs", resolve)
    cache = AsyncMock(return_value={package.get_task_id(): SimpleNamespace(path=source)})
    monkeypatch.setattr("anywork_harbor.benchmark.JobPlan.cache_tasks", cache)
    binary = tmp_path / "anywk"
    binary.write_text("#!/bin/sh\necho anywk 1.0.0\n")
    binary.chmod(0o700)
    output = tmp_path / "plan"
    main([
        "prepare", "--suite", "dev", "--task-manifest", str(ROOT / "manifests/dev.json"),
        "--task-id", name, "--variants", "A", "B", "--binary", str(binary), "--direct", "--provider", "deepseek",
        "--model", "openai/deepseek-flash", "--baseline-version", "0.172.0",
        "--cost-stop-usd", "1", "--output", str(output),
    ])
    cache.assert_awaited_once_with([package])
    plan = json.loads((output / "plan.json").read_text())
    task, = plan["tasks"]
    assert task["id"] == name and task["source"]["ref"] == ref
    assert (Path(task["path"]) / "instruction.md").read_text() == prompt
    environment = Path(task["path"]) / "environment"
    assert "rustup component add rust-analyzer rust-src" in (environment / "Dockerfile").read_text()
    assert f"COPY ra.toml {workspace}/.anywork/lsp/ra.toml" in (environment / "Dockerfile").read_text()
    assert f'linkedProjects = ["{cargo}"]' in (environment / "ra.toml").read_text()
    assert not (source / "environment/ra.toml").exists()
    assert task["agentTimeoutSec"] == task["taskConfig"]["agent"]["timeout_sec"] == timeout
    assert task["taskConfig"]["verifier"]["timeout_sec"] == verifier
    assert plan["rewardKeyExplicit"] and plan["rewardKey"] == "reward"
    assert [slot["variant"] for slot in plan["slots"]] == ["A", "B"]
    for slot in plan["slots"]:
        config = job_config(plan, slot, tmp_path, "test")
        agent, = config.agents
        assert agent.override_timeout_sec is None
        assert agent.kwargs["reasoning_effort"] == "low"


@pytest.mark.parametrize("failure", ["digest", "empty", "duplicate", "wrong-task"])
async def test_dev_rejects_registry_drift(monkeypatch, failure):
    manifest = json.loads((ROOT / "manifests/dev.json").read_text())
    task = TaskConfig(name=POSTHOG, ref=POSTHOG_REF)
    results = {
        "digest": [TaskConfig(name=POSTHOG, ref="sha256:" + "a" * 64)],
        "empty": [],
        "duplicate": [task, task],
        "wrong-task": [TaskConfig(name="different/task", ref=POSTHOG_REF)],
    }
    monkeypatch.setattr(DatasetConfig, "get_task_configs", AsyncMock(return_value=results[failure]))
    with pytest.raises(ValueError, match="开发基准"):
        await dataset_tasks(manifest)


async def test_full_keeps_all_terminal_bench_packages_in_stable_order(monkeypatch):
    manifest = json.loads((ROOT / "manifests/full.json").read_text())
    packages = [TaskConfig(name=f"suite/item-{i:02d}") for i in range(12)]

    async def resolve(dataset):
        assert (dataset.name, dataset.version) == ("terminal-bench/terminal-bench", "4.0.0")
        assert not dataset.task_names
        return packages[::-1]

    monkeypatch.setattr(DatasetConfig, "get_task_configs", resolve)
    assert await dataset_tasks(manifest) == packages


def test_dev_freezes_both_datasets_and_changes_only_dispatch(tmp_path, monkeypatch):
    sources = {}
    for task, digest in [(POSTHOG, POSTHOG_REF), (KUBERNETES, KUBERNETES_REF)]:
        source = tmp_path / task
        shutil.copytree(ROOT / "fixtures/tasks/file-task", source)
        (source / "task.toml").write_text(f'[task]\nname = "{task}"\n')
        sources[TaskConfig(name=task, ref=digest).get_task_id()] = SimpleNamespace(path=source)

    async def resolve(dataset):
        name, = dataset.task_names
        return [TaskConfig(name=name, ref={POSTHOG: POSTHOG_REF, KUBERNETES: KUBERNETES_REF}[name])]

    monkeypatch.setattr(DatasetConfig, "get_task_configs", resolve)
    monkeypatch.setattr("anywork_harbor.benchmark.JobPlan.cache_tasks", AsyncMock(return_value=sources))
    binary = tmp_path / "anywk"
    binary.write_text("#!/bin/sh\necho anywk 1.0.0\n")
    binary.chmod(0o700)
    config = tmp_path / "base.toml"
    config.write_text((ROOT / "profiles/fixture.toml").read_text() + '\n[delegation]\nmode = "automatic"\n')
    pricing = tmp_path / "rates.json"
    pricing.write_text(json.dumps({
        "schemaVersion": 1, "version": "test", "currency": "USD", "unit": "per_1m_tokens",
        "models": [{"match": "vendor/harbor-fixture", "summary": "Test model", "input": "2",
                    "output": "4", "cachedInput": "0.1", "cacheWrite": "0"}],
    }))
    output = tmp_path / "plan"
    main([
        "prepare", "--suite", "dev", "--task-manifest", str(ROOT / "manifests/dev.json"),
        "--binary", str(binary), "--base-config", str(config), "--account", "fixture",
        "--pricing-file", str(pricing),
        "--model", "vendor/harbor-fixture", "--skip-model-parsing",
        "--cost-stop-usd", "1", "--output", str(output),
    ])
    plan = json.loads((output / "plan.json").read_text())
    assert plan["automaticChildren"] and plan["variants"] == ["S", "B"]
    assert [task["dataset"] for task in plan["tasks"]] == [
        "snorkel-ai/senior-swe-bench-v2026.06@v2026.06.2", "abundant/swe-marathon@2"
    ]
    assert [s["taskId"] for s in plan["slots"]] == [POSTHOG, POSTHOG, KUBERNETES, KUBERNETES]
    assert (output / "profile-S.toml").read_bytes() == (output / "profile-B.toml").read_bytes()
    profile = load_profile(output / "profile-B.toml")
    assert profile["delegation"]["mode"] == "automatic"
    assert profile["mode_model_routes"]["mode.auto"]["effort"] == "low"
    frozen = profile["models"]["accounts"]["fixture"]["catalog"]["models"]["vendor/harbor-fixture"]
    assert frozen["description"] == "Test model"
    assert frozen["reference_usd_per_mtok"] == {
        "input": "2", "output": "4", "cacheRead": "0.1", "cacheWrite": "0",
    }
    assert "reference_usd_per_mtok" not in config.read_text()
    pricing.write_text("{}")
    assert validate_plan(output / "plan.json") == plan
    assert Path(plan["pricingFile"]).parent == output
    Path(plan["pricingFile"]).write_text("{}")
    with pytest.raises(ValueError, match="冻结的参考单价表已改变"):
        validate_plan(output / "plan.json")
    for slot in plan["slots"]:
        agent, = job_config(plan, slot, tmp_path, "test").agents
        assert agent.kwargs["no_subagents"] == (slot["variant"] == "S")
        assert agent.extra_allowed_hosts == ["127.0.0.1"]
