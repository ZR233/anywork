"""直连参数模式、独立 Codex 基线、参考单价表、#855 诊断指标与历史报告发布的契约测试。"""

from __future__ import annotations

import argparse
import copy
import importlib.util
import json
from pathlib import Path

import pytest
from archive_fixture import write_archive
from conftest import rewrite_events
from harbor.models.trial.result import TrialResult
from harbor.utils.env import resolve_env_vars
from pydantic import ValidationError

from anywork_harbor.agent import AnyworkInstalledAgent, AnyworkOptions
from anywork_harbor.artifacts import read_and_validate_run_artifacts, sha256
from anywork_harbor.benchmark import atomic_json, digest_object, job_config, run_plan
from anywork_harbor.diagnostics import extract_native_metrics
from anywork_harbor.pricing import PricingTable
from anywork_harbor.publish import assert_sanitized, publish_report, validate_history_report
from anywork_harbor.summarize import read_trial

HARBOR_ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = HARBOR_ROOT.parents[1]


def test_direct_options_validation_and_argv_building(tmp_path):
    binary = tmp_path / "anywk"
    binary.write_bytes(b"bin")
    with pytest.raises(ValidationError):
        AnyworkOptions(binary_path=binary, direct=True)
    with pytest.raises(ValidationError):
        AnyworkOptions(
            binary_path=binary,
            direct=True,
            direct_provider="openai",
            direct_api="responses",
        )
    with pytest.raises(ValidationError):
        AnyworkOptions(
            binary_path=binary,
            direct=True,
            direct_base_url="https://api.example.com/v1",
            account_id="bad",
        )

    agent = AnyworkInstalledAgent(
        logs_dir=tmp_path / "logs",
        model_name="openai/gpt-5.4",
        binary_path=binary,
        direct=True,
        direct_provider="openai-compatible",
        direct_base_url="https://api.example.com/v1",
        direct_api_key_env="MY_BENCH_KEY",
        direct_api="responses",
        reasoning_effort="high",
        no_subagents=True,
        max_inferences=60,
        max_output_tokens=90000,
    )
    agent.private = Path("/tmp/anywk-harbor/test-id")
    agent.native = Path("/logs/agent/native")
    agent.task_cwd = "/workspace"
    agent.skill_dirs = []
    argv = agent.command_argv()
    assert "--no-user-config" in argv
    assert "--no-subagents" in argv
    assert argv[argv.index("--max-inferences") + 1] == "60"
    assert argv[argv.index("--max-output-tokens") + 1] == "90000"
    assert "--account" not in argv
    assert ["--provider", "openai-compatible"] == argv[argv.index("--provider") : argv.index("--provider") + 2]
    assert ["--base-url", "https://api.example.com/v1"] == argv[
        argv.index("--base-url") : argv.index("--base-url") + 2
    ]
    assert ["--api-key-env", "MY_BENCH_KEY"] == argv[
        argv.index("--api-key-env") : argv.index("--api-key-env") + 2
    ]
    assert ["--api", "responses"] == argv[argv.index("--api") : argv.index("--api") + 2]
    assert ["--model", "gpt-5.4"] == argv[argv.index("--model") : argv.index("--model") + 2]


def test_direct_job_config_supports_codex_and_anywork_without_leaking_secret(
    tmp_path, monkeypatch
):
    secret = "sk-synthetic-secret-value-not-leaked"
    monkeypatch.setenv("CUSTOM_MODEL_KEY", secret)
    auth_file = tmp_path / "auth.json"
    auth_file.write_text('{"tokens":{}}')
    plan = {
        "connectionMode": "direct",
        "tasks": [{"id": "task-1", "path": str(HARBOR_ROOT / "fixtures/tasks/file-task")}],
        "envNames": ["CUSTOM_MODEL_KEY"],
        "binaryPath": "/binary/anywk",
        "profiles": {},
        "model": "openai/gpt-5.4",
        "nativeModel": "gpt-5.4",
        "skipModelParsing": False,
        "accountId": None,
        "directProvider": "openai-compatible",
        "directBaseUrl": "https://proxy.example.com/v1",
        "directApiKeyEnv": "CUSTOM_MODEL_KEY",
        "directApi": "responses",
        "codexAuthFile": str(auth_file),
        "baselineAgent": "codex",
        "baselineVersion": "0.172.0",
        "mode": "mode.auto",
        "maxModelSteps": None,
        "effort": "high",
        "skills": [],
        "suite": "dev",
    }

    codex_cfg = job_config(plan, {"variant": "A", "taskId": "task-1"}, tmp_path, "job-a")
    assert secret not in codex_cfg.model_dump_json()
    assert codex_cfg.agents[0].env["OPENAI_BASE_URL"] == "https://proxy.example.com/v1"
    assert codex_cfg.agents[0].env["OPENAI_API_KEY"] == "${CUSTOM_MODEL_KEY}"
    assert codex_cfg.agents[0].env["CODEX_AUTH_JSON_PATH"] == str(auth_file)
    assert codex_cfg.agents[0].env["CODEX_FORCE_AUTH_JSON"] == "1"
    assert resolve_env_vars(codex_cfg.agents[0].env)["OPENAI_API_KEY"] == secret

    anywork_cfg = job_config(plan, {"variant": "B", "taskId": "task-1"}, tmp_path, "job-b")
    assert secret not in anywork_cfg.model_dump_json()
    solo = job_config(plan, {"variant": "S", "taskId": "task-1"}, tmp_path, "job-s")
    assert not anywork_cfg.agents[0].kwargs["no_subagents"]
    assert solo.agents[0].kwargs == {**anywork_cfg.agents[0].kwargs, "no_subagents": True}
    assert anywork_cfg.agents[0].kwargs["direct"] is True
    assert anywork_cfg.agents[0].kwargs["direct_api_key_env"] == "CUSTOM_MODEL_KEY"
    assert "config_path" not in anywork_cfg.agents[0].kwargs


def test_pricing_table_exact_prefix_boundaries_and_decimal_math():
    table = PricingTable.from_file()
    assert table is not None
    assert table.lookup("openai/gpt-5.4") is not None
    assert table.lookup("openai/gpt-5.4-2026-12") == table.lookup("gpt-5.4")
    assert table.lookup("gpt-50") is None
    assert table.lookup("unknown-model-xyz") is None

    # gpt-5.4: input 2.5, cachedInput 0.25, cacheWrite 2.5, output 15 (per 1M)
    # 1_000_000 input (800_000 cached => 200_000 uncached) + 100_000 output
    # = 0.2*2.5 + 0.8*0.25 + 0.1*15 = 0.5 + 0.2 + 1.5 = 2.2
    usd = table.estimate_tokens_usd(
        "openai/gpt-5.4",
        input_tokens=1_000_000,
        cached_input_tokens=800_000,
        output_tokens=100_000,
    )
    assert usd == "2.2"
    assert (
        table.estimate_tokens_usd(
            "openai/gpt-5.4",
            input_tokens=100,
            cached_input_tokens=200,
            output_tokens=10,
        )
        is None
    )


def _write_discover_archive(tmp_path: Path) -> Path:
    """构造覆盖 #855 场景的 Run Export v4：含同代次重复 discover、压缩后新代次 discover 与 run_code 往返。"""
    dest = tmp_path / "discover-archive"
    write_archive(REPO_ROOT, dest)
    result = json.loads((dest / "result.json").read_text())
    events = [json.loads(line) for line in (dest / "events.jsonl").read_text().splitlines()]
    completion_tpl = copy.deepcopy(next(e for e in events if e["type"] == "completion"))
    bill_tpl = copy.deepcopy(next(e for e in events if e["type"] == "inferenceFinished"))

    def write_blob(raw: bytes, media: str = "application/json") -> dict:
        digest = sha256(raw)
        rel = f"contents/{digest}.bin"
        (dest / rel).write_bytes(raw)
        return {
            "path": rel,
            "byteLength": len(raw),
            "sha256": digest,
            "mediaType": media,
            "encoding": "utf-8",
        }

    def make_bill(
        inf_id: str,
        *,
        amount: str,
        in_tok: int,
        cache_tok: int,
        out_tok: int,
        prefix_reason: str | None = None,
    ) -> dict:
        ev = copy.deepcopy(bill_tpl)
        ev["threadId"] = "thread-root"
        ev["data"]["auxiliary"] = False
        bill = ev["data"]["billing"]
        bill["inferenceId"] = inf_id
        bill["modelId"] = "gpt-5.4"
        bill["purpose"] = "main"
        bill["prefixChangedReason"] = prefix_reason
        bill["accounting"]["usage"] = {
            "inputTokens": in_tok,
            "outputTokens": out_tok,
            "cacheReadTokens": cache_tok,
            "cacheWriteTokens": 0,
            "reasoningTokens": 0,
            "totalTokens": in_tok + out_tok,
        }
        bill["accounting"]["costs"]["standard"]["value"] = {
            "kind": "known",
            "amount": {"amount": amount, "currency": "USD"},
            "evidence": "officialTariff",
        }
        return ev

    def make_tool(
        inf_id: str, seq: int, call_id: str, name: str, args_str: str, out_text: str, *, failed: bool = False
    ) -> dict:
        ev = copy.deepcopy(completion_tpl)
        ev["threadId"] = "thread-root"
        ev["source"]["attemptId"] = inf_id
        ev["source"]["toolCallId"] = call_id
        ev["source"]["historyEventSeq"] = seq
        ev["source"]["historyEventId"] = f"ev-tool-{seq}"
        atom = ev["data"]["atom"]
        atom["entityId"] = f"ent-tool-{seq}"
        atom["entityKind"] = "toolCall"
        atom["textChannel"] = None
        atom["singleVisibility"] = None
        atom["tool"] = {"callId": call_id, "name": name}
        header = ev["data"]["header"]["event"]
        header.update(
            seq=seq,
            eventId=f"ev-tool-{seq}",
            entityId=f"ent-tool-{seq}",
            attemptId=inf_id,
            callId=call_id,
            toolName=name,
            timelineRole="work",
            kind="toolCompleted",
        )
        header["original"].update(originalKind="toolCall", toolName=name)
        material = write_blob(out_text.encode(), "text/plain")
        ref = {
            "resourceId": "pl.studio.resource:019a901a-2345-789a-8abc-0123456789ab",
            "bytes": material["byteLength"],
            "mediaType": "text/plain",
        }
        payload = {
            "contract": "anywork.event/3",
            "type": "tool",
            "meta": atom,
            "data": {
                "invocation": {"toolCallId": call_id, "name": name},
                "state": {"kind": "failed" if failed else "succeeded"},
            },
            "turnId": header["turnId"],
            "arguments": args_str,
            "result": ref,
        }
        manifest_line = json.dumps(
            {"jsonPointer": "/result", "resourceRef": ref, "role": "toolOutput", **material}
        ).encode() + b"\n"
        ev["data"]["payload"] = write_blob(json.dumps(payload).encode())
        ev["data"]["contentsManifest"] = write_blob(manifest_line, "application/x-ndjson")
        return ev

    # 仅保留根成员及其启动/封口事件，构造完整自洽的 5 轮根线程归档
    head = [
        e
        for e in events
        if e["type"] in ("runStarted", "skillsDiscovered")
        or (e["type"] == "agentRegistered" and e["threadId"] == "thread-root")
    ]
    tail = [
        e
        for e in events
        if (e["type"] == "threadSealed" and e["threadId"] == "thread-root")
        or e["type"] == "runSealed"
    ]
    # 1: 首次 api(list) -> 2: run_code -> 3: 同代次重复 api(list) -> 4: 压缩后重新 api(details) -> 5: run_code(failed)
    mid = [
        make_bill("inf-1", amount="1", in_tok=1000, cache_tok=0, out_tok=100, prefix_reason="initial"),
        make_tool("inf-1", 10, "c-1", "api", '{"query":"exec"}', "exec-summary"),
        make_bill("inf-2", amount="2", in_tok=2000, cache_tok=1600, out_tok=200, prefix_reason="contextAppended"),
        make_tool("inf-2", 11, "c-2", "run_code", '{"code":"exec()"}', "ok"),
        make_bill("inf-3", amount="3", in_tok=3000, cache_tok=2400, out_tok=100, prefix_reason="contextAppended"),
        make_tool("inf-3", 12, "c-3", "api", '{"query":"exec"}', "exec-summary"),
        make_bill("inf-4", amount="2", in_tok=1500, cache_tok=0, out_tok=100, prefix_reason="contextCompacted"),
        make_tool("inf-4", 13, "c-4", "api", '{"query":"exec"}', "exec-summary"),
        make_bill("inf-5", amount="2", in_tok=2500, cache_tok=2000, out_tok=200, prefix_reason="contextAppended"),
        make_tool("inf-5", 14, "c-5", "run_code", '{"code":"exec()"}', "err", failed=True),
    ]
    # 同步更新 threadSealed / runSealed / result.usage.byThread 的 historyCut 与 inferenceCount
    for ev in tail:
        if ev["type"] == "threadSealed" and ev["threadId"] == "thread-root":
            ev["data"]["historyCut"]["historySeq"] = 14
            ev["data"]["summary"]["totals"]["inferenceCount"] = 5
            root_summary = copy.deepcopy(ev["data"]["summary"])
        if ev["type"] == "runSealed":
            ev["data"]["members"] = [
                m for m in ev["data"]["members"] if m["threadId"] == "thread-root"
            ]
            ev["data"]["members"][0]["historyCut"]["historySeq"] = 14
    result["usage"]["byThread"] = [
        {**entry, "summary": root_summary}
        for entry in result["usage"]["byThread"]
        if entry["threadId"] == "thread-root"
    ]
    result["settlement"]["members"] = [
        member for member in result["settlement"]["members"] if member["threadId"] == "thread-root"
    ]
    rewrite_events(dest, [*head, *mid, *tail], result)
    return dest


def test_native_diagnostics_detects_redundant_discover_and_compaction_reset(tmp_path):
    dest = _write_discover_archive(tmp_path)
    artifacts = read_and_validate_run_artifacts(dest, expected_exit=0)
    metrics = extract_native_metrics(artifacts, pricing=PricingTable.from_file())
    diag = metrics["diagnostics"]
    assert diag["inferences"] == 5
    assert diag["toolCalls"] == 5
    assert diag["toolErrorCalls"] == 1
    assert diag["discoverToolsCalls"] == 3
    assert diag["discoverListCalls"] == 3
    # c-3 与 c-1 同前缀代次完全一致（参数键序不同仍归一化命中）；c-4 在 contextCompacted 新代次内不算重复
    assert diag["redundantDiscoverCalls"] == 1
    assert diag["discoverOnlyInferences"] == 3
    assert diag["discoverOnlyInferenceRatio"] == pytest.approx(0.6)
    # 根总费 = 1+2+3+2+2 = 10；discover-only 费用 = 1+3+2 = 6 => 60%
    assert diag["discoverCostShare"] == pytest.approx(0.6)
    # inf-1 -> inf-2 与 inf-4 -> inf-5 两次 discover -> run_code 往返
    assert diag["discoverThenRunCodePairs"] == 2
    assert diag["runCodeCalls"] == 2
    assert diag["compactionCount"] == 1
    assert metrics["tokens"]["input"] == 10000
    assert metrics["tokens"]["cachedInput"] == 6000
    assert metrics["tokens"]["cacheHitRate"] == pytest.approx(0.6)


async def test_reference_cost_stop_basis_stops_at_reference_threshold(tmp_path, monkeypatch):
    plan = {
        "schemaVersion": 1,
        "slots": [{"slotId": "next"}],
        "costStopUsd": "1.5",
        "costStopBasis": "reference",
    }
    plan["hash"] = digest_object(plan)
    monkeypatch.setattr("anywork_harbor.benchmark.validate_plan", lambda path: plan)
    output = tmp_path / "run"
    output.mkdir()
    atomic_json(
        output / "checkpoint.json",
        {
            "planHash": plan["hash"],
            "slots": {
                "s1": {
                    "status": "terminal",
                    "costComplete": False,
                    "costUsd": None,
                    "referenceCostUsd": "1.5",
                    "cleanupClean": True,
                }
            },
        },
    )
    await run_plan(
        argparse.Namespace(
            plan=tmp_path / "plan.json", output=output, cost_stop_usd="1.5", wall_budget_sec=None
        )
    )
    state = json.loads((output / "checkpoint.json").read_text())
    assert state["stopReason"] == "costStopReached"


def test_publish_sanitized_history_report_and_site_build_end_to_end(tmp_path):
    run_dir = tmp_path / "harbor-run"
    run_dir.mkdir()

    # 准备 B 组（Anywork 直连）和 A 组（Codex）的两个模拟 trial
    b_archive = _write_discover_archive(tmp_path)
    b_trial = run_dir / "jobs/job-b/t1"
    (b_trial / "agent").mkdir(parents=True)
    b_archive.rename(b_trial / "agent/native")
    (b_trial / "agent/adapter.json").write_text(
        json.dumps({"artifactValidation": "passed", "cliExitCode": 0})
    )
    # 模拟直连模式临时随机账号 ID，不应触发 fixedModelRouteMismatch
    native_res = json.loads((b_trial / "agent/native/result.json").read_text())
    for item in native_res["usage"]["byModel"]:
        item["accountId"] = "run-ephemeral-1234"
        item["modelId"] = "gpt-5.4"
    (b_trial / "agent/native/result.json").write_text(json.dumps(native_res))
    b_doc = TrialResult.model_validate(
        {
            "task_name": "task-alpha",
            "trial_name": "trial-b",
            "trial_uri": b_trial.as_uri(),
            "task_id": {"path": str(tmp_path / "task-alpha")},
            "task_checksum": "abc",
            "config": {"task": {"path": str(tmp_path / "task-alpha")}},
            "agent_info": {"name": "anywk", "version": "6.86.0"},
            "verifier_result": {"rewards": {"reward": 1.0}},
            "agent_result": {"metadata": {"artifactValidation": "passed"}},
        }
    )
    (b_trial / "result.json").write_text(b_doc.model_dump_json())

    a_trial = run_dir / "jobs/job-a/t1"
    (a_trial / "agent").mkdir(parents=True)
    (a_trial / "agent/trajectory.json").write_text(
        json.dumps(
            {
                "steps": [
                    {"source": "agent", "tool_calls": [{"name": "shell"}, {"name": "apply_patch"}]},
                    {"source": "agent", "tool_calls": [{"name": "shell"}]},
                ]
            }
        )
    )
    a_doc = TrialResult.model_validate(
        {
            "task_name": "task-alpha",
            "trial_name": "trial-a",
            "trial_uri": a_trial.as_uri(),
            "task_id": {"path": str(tmp_path / "task-alpha")},
            "task_checksum": "abc",
            "config": {"task": {"path": str(tmp_path / "task-alpha")}},
            "agent_info": {"name": "codex", "version": "0.172.0"},
            "verifier_result": {"rewards": {"reward": 1.0}},
            "agent_result": {
                "cost_usd": 0.42,
                "model_usage": {
                    "gpt-5.4": {
                        "n_input_tokens": 20000,
                        "n_cache_tokens": 12000,
                        "n_output_tokens": 1000,
                    }
                },
            },
        }
    )
    (a_trial / "result.json").write_text(a_doc.model_dump_json())

    plan = {
        "schemaVersion": 1,
        "planId": "plan-0001",
        "suite": "dev",
        "taskSelection": "subset",
        "connectionMode": "direct",
        "binary": {"version": "6.86.0", "gitCommit": "553b35579339bb1c496a3fc18d416e2babf9300c"},
        "harborCommit": "06d0e86a8cfbac213548e0caec533afc5d81ff31",
        "dataset": "terminal-bench/terminal-bench@4.0.0",
        "tasks": [{"id": "task-alpha"}],
        "variants": ["A", "B"],
        "model": "openai/gpt-5.4",
        "nativeModel": "gpt-5.4",
        "accountId": None,
        "effort": "high",
        "mode": "mode.auto",
        "baselineAgent": "codex",
        "baselineVersion": "0.172.0",
        "attempts": 1,
        "slots": [
            {"slotId": "s-a", "taskId": "task-alpha", "variant": "A", "repeat": 1},
            {"slotId": "s-b", "taskId": "task-alpha", "variant": "B", "repeat": 1},
        ],
        "rewardKey": "reward",
        "rewardKeyExplicit": False,
        "passThreshold": 1.0,
    }
    plan["hash"] = digest_object(plan)
    atomic_json(run_dir / "plan.json", plan)
    atomic_json(
        run_dir / "checkpoint.json",
        {
            "planHash": plan["hash"],
            "launcherRunId": "bench-run-20261211",
            "slots": {
                "s-a": {
                    "slotId": "s-a",
                    "taskId": "task-alpha",
                    "variant": "A",
                    "repeat": 1,
                    "status": "terminal",
                    "trialResultPath": str(a_trial / "result.json"),
                },
                "s-b": {
                    "slotId": "s-b",
                    "taskId": "task-alpha",
                    "variant": "B",
                    "repeat": 1,
                    "status": "terminal",
                    "trialResultPath": str(b_trial / "result.json"),
                },
            },
        },
    )

    # 直连模式 B 组不因临时账号 ID 失败
    rec_b = read_trial(b_trial / "result.json", plan, {"variant": "B"})
    assert rec_b["rewardValid"] is True
    assert rec_b["diagnostics"]["redundantDiscoverCalls"] == 1

    reports_root = tmp_path / "reports"
    written = publish_report(
        run_dir,
        reports_root=reports_root,
        note="fix #855 verification",
        recorded_at="2026-12-11T10:00:00Z",
    )
    payload = json.loads(written.read_text(encoding="utf-8"))
    validate_history_report(payload)
    assert str(tmp_path) not in written.read_text(encoding="utf-8")
    assert {v["variant"] for v in payload["variants"]} == {"A", "B"}
    variant_a = next(v for v in payload["variants"] if v["variant"] == "A")
    variant_b = next(v for v in payload["variants"] if v["variant"] == "B")
    assert variant_a["version"] == "0.172.0"
    assert variant_a["costs"]["referenceUsd"] is not None
    assert variant_a["diagnostics"]["toolCalls"] == 3
    assert variant_b["connectionMode"] == "direct"
    assert variant_b["diagnostics"]["discoverCostShare"] == pytest.approx(0.6)

    # 敏感信息拦截
    with pytest.raises(ValueError, match="脱敏"):
        assert_sanitized({"note": "leak /home/alice/secret"})
    with pytest.raises(ValueError, match="脱敏"):
        assert_sanitized({"note": "sk-1234567890abcdefghij"})

    # 端到端验证 site/build.py 聚合与打包校验
    spec = importlib.util.spec_from_file_location("site_build", REPO_ROOT / "site/build.py")
    site_build = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(site_build)
    pages_out = tmp_path / "pages-out"
    count = site_build.build_site(REPO_ROOT, pages_out, reports_dir=reports_root)
    assert count == 1
    index = json.loads((pages_out / "benchmarks/data/index.json").read_text(encoding="utf-8"))
    assert len(index["runs"]) == 1
    assert index["runs"][0]["runId"] == "bench-run-20261211"
    assert index["runs"][0]["taskIds"] == ["task-alpha"]
    assert "tasks" not in index["runs"][0]["variants"][0]
    detail = json.loads(
        (pages_out / "benchmarks/data/runs/bench-run-20261211.json").read_text(encoding="utf-8")
    )
    assert len(detail["variants"][0]["tasks"]) == 1

    # 未通过也有耗时。按实际调度量加权，不能用成功任务 P50 或各题均值的平均代替。
    run = copy.deepcopy(payload)
    run["taskIds"].append("task-beta")
    for row in run["variants"]:
        alpha = row["tasks"][0]
        alpha.update(scheduled=1, wallMsMean=100)
        row["tasks"].append({**alpha, "taskId": "task-beta", "scheduled": 3,
                             "wallMsMean": 500, "successes": 0})
        row.update(scheduled=4, planned=4)
    written.write_text(json.dumps(run), encoding="utf-8")
    site_build.assemble_benchmarks_data(reports_root, pages_out)
    data = json.loads((pages_out / "benchmarks/data/index.json").read_text(encoding="utf-8"))
    assert data["runs"][0]["variants"][0]["wallMsMean"] == 400

    # 同一份 schema 约束发布器和页面构建，包括嵌套指标。
    del run["variants"][0]["tasks"][0]["tokens"]["cacheHitRate"]
    written.write_text(json.dumps(run), encoding="utf-8")
    with pytest.raises(ValueError, match="tokens"):
        site_build.assemble_benchmarks_data(reports_root, pages_out)
