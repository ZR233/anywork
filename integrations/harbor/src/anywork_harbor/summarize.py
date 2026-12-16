"""保留全部投放结果、未知值及配对边界的评测报告。"""

import argparse
import csv
import json
import math
import random
import statistics
from collections import defaultdict
from decimal import localcontext
from pathlib import Path

from .artifacts import read_and_validate_run_artifacts, read_json
from .costs import aggregate_costs, decimal_text, decimal_value, sum_decimal, summarize_costs
from .diagnostics import (
    aggregate_diagnostics,
    aggregate_tokens,
    empty_diagnostics,
    empty_tokens,
    extract_baseline_metrics,
    extract_native_metrics,
)
from .pricing import PricingTable

COMPARISONS = (("A", "B"), ("B", "C"), ("C", "D"), ("S", "B"), ("A", "S"))


def _duration(value):
    if value is None or value.started_at is None or value.finished_at is None:
        return None
    return (value.finished_at - value.started_at).total_seconds() * 1000


def purpose_usage(artifacts):
    groups = {}
    for event in artifacts.events:
        if event["type"] != "inferenceFinished":
            continue
        data = event["data"]
        bill = data["billing"]
        key = (bill["purpose"], data["auxiliary"])
        group = groups.setdefault(key, {"purpose": key[0], "auxiliary": key[1], "calls": []})
        accounting = bill["accounting"]
        group["calls"].append(
            {
                "threadId": event["threadId"],
                "inferenceId": bill["inferenceId"],
                "accountId": bill.get("accountId"),
                "modelId": bill.get("modelId"),
                "accounting": accounting,
                "billingContext": bill.get("billingContext"),
            }
        )
    for group in groups.values():
        fields = (
            "inputTokens",
            "outputTokens",
            "cacheReadTokens",
            "cacheWriteTokens",
            "reasoningTokens",
            "totalTokens",
        )
        totals, known, missing = {}, {}, {}
        for field in fields:
            values = [(call["accounting"].get("usage") or {}).get(field) for call in group["calls"]]
            missing[field] = sum(value is None for value in values)
            known[field] = sum(value for value in values if value is not None)
            totals[field] = known[field] if not missing[field] else None
        group.update(
            inferenceCount=len(group["calls"]),
            totals=totals,
            knownTotals=known,
            unknownCounts=missing,
        )
    return list(groups.values())


def read_trial(
    path: Path, plan: dict, slot: dict, pricing: PricingTable | None = None
) -> dict:
    try:
        return _read_trial(path, plan, slot, pricing=pricing)
    except (OSError, ValueError, TypeError, RuntimeError) as error:
        return {
            "trialResultPath": str(path),
            "rewardValid": False,
            "reward": None,
            "invalidReason": ["unreadableTrialArtifacts"],
            "exceptionTypes": [type(error).__name__],
            "artifactValidation": "failed",
            "cleanupClean": False,
            "costComplete": False,
            "costUsd": None,
            "knownCostUsd": None,
            "actualCostUsd": None,
            "actualCostComplete": False,
            "knownActualCostUsd": None,
            "referenceCostUsd": None,
            "knownReferenceCostUsd": None,
            "costMetric": "standard",
            "costs": summarize_costs(None),
            "tokens": empty_tokens(),
            "diagnostics": empty_diagnostics(),
            "usageComplete": False,
            "traceComplete": False,
        }


def _read_trial(
    path: Path, plan: dict, slot: dict, pricing: PricingTable | None = None
) -> dict:
    from harbor.models.trial.result import TrialResult

    if pricing is None:
        pricing = PricingTable.from_plan(plan)
    trial = TrialResult.model_validate(read_json(path))
    directory = path.parent / "agent"
    adapter = (
        read_json(directory / "adapter.json") if (directory / "adapter.json").is_file() else {}
    )
    native_path = directory / "native/result.json"
    native = {}
    native_invalid = False
    artifacts = None
    purposes = []
    extracted = None
    if native_path.is_file():
        try:
            native = read_json(native_path)
            artifacts = read_and_validate_run_artifacts(
                directory / "native",
                require_success=native.get("exitCode") == 0,
                expected_exit=adapter.get("cliExitCode"),
            )
            purposes = purpose_usage(artifacts)
            extracted = extract_native_metrics(artifacts, pricing=pricing)
        except (RuntimeError, ValueError, TypeError, OSError):
            native_invalid = True
            native = {}
    context = trial.agent_result
    metadata = context.metadata if context and context.metadata else {}
    cleanup = (
        read_json(directory / "cleanup.json")
        if (directory / "cleanup.json").is_file()
        else (metadata.get("cleanup") or {"clean": True})
    )
    errors = [error.exception_type for error in trial.recorded_exceptions()]
    validation = adapter.get("artifactValidation", metadata.get("artifactValidation"))
    reasons = []
    if native_invalid:
        reasons.append("nativeArtifactInvalid")
        validation = "failed"
    elif artifacts is not None and not artifacts.complete and validation != "failed":
        validation = "partial"
    if not trial.reward_valid:
        reasons.append("harborRewardInvalid")
    if (
        any(error in ("AnywkSetupError", "AnywkArtifactError", "AnywkShutdownError") for error in errors)
        or native.get("exitCode") in (12, 13)
        or adapter.get("cliExitCode") in (12, 13)
    ):
        reasons.append("anywkInfrastructureError")
    if not cleanup.get("clean"):
        reasons.append("cleanupFailed")
    if validation == "failed" or (native.get("exitCode") == 0 and validation != "passed"):
        reasons.append("artifactValidationFailed")
    rewards = trial.verifier_result.rewards if trial.verifier_result else {}
    if len(rewards or {}) > 1 and not plan.get("rewardKeyExplicit", False):
        reasons.append("ambiguousRewardKey")
    reward = (rewards or {}).get(plan["rewardKey"])
    if not isinstance(reward, (int, float)) or not math.isfinite(reward):
        reasons.append("missingOrInvalidSelectedReward")
        reward = None
    usage = native.get("usage") or {}
    baseline = slot.get("variant") == "A"
    if baseline:
        extracted = extract_baseline_metrics(
            directory, context, default_model=plan.get("model"), pricing=pricing
        )
    elif extracted is None:
        extracted = {
            "tokens": empty_tokens(),
            "referenceCostUsd": None,
            "knownReferenceCostUsd": None,
            "diagnostics": empty_diagnostics(),
        }
    costs = summarize_costs(usage.get("costs") if not native_invalid else None)
    standard, actual = costs["standard"], costs["actual"]
    cost = standard["costUsd"]
    complete_cost = cost is not None
    agent_version = (
        (trial.agent_info.version if trial.agent_info else None) or plan.get("baselineVersion")
        if baseline
        else ((native.get("build") or {}).get("version") or (plan.get("binary") or {}).get("version"))
    )
    result = {
        "reward": reward,
        "rewardValid": not reasons,
        "invalidReason": reasons,
        "exceptionTypes": errors,
        "cleanupClean": cleanup.get("clean") is True,
        "cleanup": cleanup,
        "artifactValidation": validation,
        "agentVersion": agent_version,
        "cliCompleted": native.get("executionOutcome") == "completed" and native.get("exitCode") == 0,
        "traceComplete": native.get("traceComplete"),
        "usageComplete": native.get("usageComplete"),
        "costComplete": complete_cost,
        "costUsd": cost,
        "knownCostUsd": standard["knownCostUsd"],
        "actualCostUsd": actual["costUsd"],
        "actualCostComplete": actual["costUsd"] is not None,
        "knownActualCostUsd": actual["knownCostUsd"],
        "referenceCostUsd": extracted["referenceCostUsd"],
        "knownReferenceCostUsd": extracted["knownReferenceCostUsd"],
        "costMetric": "standard",
        "costs": costs,
        "tokens": extracted["tokens"],
        "diagnostics": extracted["diagnostics"],
        "collaboration": extracted.get("collaboration"),
        # 外部基线的单费用不证明 standard/actual 类别，只保留原始诊断，不重定价。
        "baselineReportedCostUsd": str(context.cost_usd)
        if baseline and context and context.cost_usd is not None
        else None,
        "exportCostComplete": native.get("costComplete"),
        "runId": native.get("runId"),
        "executionOutcome": native.get("executionOutcome"),
        "shutdownHealth": (native.get("shutdown") or {}).get("outcome"),
        "nativeExitCode": native.get("exitCode"),
        "usage": usage,
        "purposeUsage": purposes,
        "pricingComparability": "baselineUnclassified"
        if baseline
        else (
            "nativeDirectUnfrozenTariff"
            if plan.get("connectionMode") == "direct"
            else "nativeFrozenStandardTariff"
        ),
        "modelUsage": {
            key: value.model_dump(mode="json") for key, value in (context.model_usage or {}).items()
        }
        if baseline and context
        else None,
        "timing": {
            "harborAgentMs": _duration(trial.agent_execution),
            "environmentSetupMs": _duration(trial.environment_setup),
            "agentSetupMs": _duration(trial.agent_setup),
            "verifierMs": _duration(trial.verifier),
            "adapterValidationMs": adapter.get("validationWallMs"),
            **native.get("timing", {}),
        },
        "timedOut": any("Timeout" in error for error in errors),
        "trialResultPath": str(path),
    }
    if slot.get("variant") == "S":
        members = (result["collaboration"] or {}).get("threads", [])
        if len(members) != 1 or members[0]["parentThreadId"] is not None:
            result["rewardValid"] = False
            result["invalidReason"].append("soloThreadCountMismatch")
            result["artifactValidation"] = "failed"
    if slot.get("variant") in ("S", "B") and plan.get("automaticChildren"):
        roots = [
            thread for thread in (result["collaboration"] or {}).get("threads", [])
            if thread["parentThreadId"] is None
        ]
        if len(roots) != 1 or not roots[0]["routes"] or any(
            route["modelId"] != plan["nativeModel"] or route["accountId"] != plan["accountId"]
            or (plan.get("effort") and route["effort"] != plan["effort"])
            for route in roots[0]["routes"]
        ):
            result["rewardValid"] = False
            result["invalidReason"].append("fixedModelRouteMismatch")
            result["artifactValidation"] = "failed"
    elif slot.get("variant") in ("B", "S"):
        is_direct = plan.get("connectionMode") == "direct"
        mismatches = [
            model
            for model in usage.get("byModel", [])
            if model.get("modelId") != plan["nativeModel"]
            or (not is_direct and model.get("accountId") != plan["accountId"])
        ]
        if mismatches:
            result["rewardValid"] = False
            result["invalidReason"].append("fixedModelRouteMismatch")
            result["artifactValidation"] = "failed"
    if baseline and context and context.model_usage:
        result["modelUsage"] = {
            key: value.model_dump() for key, value in context.model_usage.items()
        }
    return result


def quantile(values, probability):
    if not values:
        return None
    ordered = sorted(values)
    position = (len(ordered) - 1) * probability
    lower = math.floor(position)
    upper = math.ceil(position)
    return ordered[lower] + (ordered[upper] - ordered[lower]) * (position - lower)


def paired_bootstrap(records, left, right, threshold):
    values = defaultdict(lambda: defaultdict(list))
    for record in records:
        if record.get("rewardValid"):
            values[record["variant"]][record["taskId"]].append(record["reward"])
    a, b = values[left], values[right]
    shared = sorted(set(a) & set(b))
    expected = {r["taskId"] for r in records if r["variant"] in (left, right)}
    differences = [statistics.mean(b[task]) - statistics.mean(a[task]) for task in shared]
    rng = random.Random(20261113)
    samples = (
        [statistics.mean(rng.choices(differences, k=len(differences))) for _ in range(10_000)]
        if differences
        else []
    )
    return {
        "left": left,
        "right": right,
        "nTasks": len(shared),
        "missingPairs": len(expected) - len(shared),
        "meanRewardDifference": statistics.mean(differences) if differences else None,
        "interval95": [quantile(samples, 0.025), quantile(samples, 0.975)],
        "stableConclusionAllowed": len(shared) >= 10,
        "method": "task-mean paired bootstrap; 10000; seed=20261113",
    }


def aggregate(plan: dict, records: list[dict]) -> dict:
    scheduled = len(records)
    valid = [record for record in records if record.get("rewardValid")]
    successes = [record for record in valid if record["reward"] >= plan["passThreshold"]]
    costs = aggregate_costs(records)
    standard, actual = costs["standard"], costs["actual"]
    total = standard["costUsd"]
    complete_cost = total is not None
    unknown_costs = standard["completeness"]["unknownUsdTrials"]
    cost_per_success = None
    if successes and complete_cost:
        with localcontext() as context:
            # 报告均值而非重新计价；循环小数最多保留 50 位有效数字。
            context.prec = max(50, len(total.replace(".", "").lstrip("-")))
            cost_per_success = decimal_text(decimal_value(total) / len(successes))
    latencies = {}
    for key in ("harborAgentMs", "agentWallMs"):
        values = [
            record["timing"][key]
            for record in successes
            if not record.get("timedOut") and record.get("timing", {}).get(key) is not None
        ]
        latencies[key] = {
            "n": len(values),
            "p50": quantile(values, 0.5),
            "p95": quantile(values, 0.95),
        }
    ref_values = [r.get("referenceCostUsd") for r in records]
    known_refs = [
        r.get("knownReferenceCostUsd")
        for r in records
        if r.get("knownReferenceCostUsd") is not None
    ]
    reference_total = (
        decimal_text(sum_decimal(ref_values))
        if records and all(v is not None for v in ref_values)
        else None
    )
    known_reference_total = decimal_text(sum_decimal(known_refs)) if known_refs else None
    baseline_reported = [
        r.get("baselineReportedCostUsd")
        for r in records
        if r.get("baselineReportedCostUsd") is not None
    ]
    baseline_reported_total = (
        decimal_text(sum_decimal(baseline_reported))
        if records and len(baseline_reported) == len(records)
        else None
    )
    tokens = aggregate_tokens(records)
    diagnostics = aggregate_diagnostics(records)
    return {
        "planned": len(plan["slots"]),
        "scheduled": scheduled,
        "valid": len(valid),
        "invalid": scheduled - len(valid),
        "successes": len(successes),
        "validRewardMean": statistics.mean(r["reward"] for r in valid) if valid else None,
        "validCoverage": len(valid) / scheduled if scheduled else None,
        "deliveryRate": len(successes) / scheduled if scheduled else None,
        "cliCompletedRate": sum(r.get("cliCompleted", False) for r in records) / scheduled
        if scheduled
        else None,
        "costUsd": total,
        "costComplete": complete_cost,
        "knownCostUsd": standard["knownCostUsd"],
        "actualCostUsd": actual["costUsd"],
        "knownActualCostUsd": actual["knownCostUsd"],
        "actualCostComplete": actual["costUsd"] is not None,
        "referenceCostUsd": reference_total,
        "knownReferenceCostUsd": known_reference_total,
        "baselineReportedCostUsd": baseline_reported_total,
        "costMetric": "standard",
        "costs": costs,
        "tokens": tokens,
        "diagnostics": diagnostics,
        "unknownCostRate": unknown_costs / scheduled if scheduled else None,
        "costPerSuccess": cost_per_success,
        "costPerSuccessStatus": "notApplicable"
        if not successes
        else ("known" if complete_cost else "unknown"),
        "timeouts": sum(r.get("timedOut", False) for r in records),
        "timeoutRate": sum(r.get("timedOut", False) for r in records) / scheduled
        if scheduled
        else None,
        "latency": latencies,
    }


def summarize(source: Path, output: Path):
    plan, state = read_json(source / "plan.json"), read_json(source / "checkpoint.json")
    if state["planHash"] != plan["hash"]:
        raise ValueError("检查点与计划身份不一致")
    records = list(state["slots"].values())
    for record in records:
        if record.get("trialResultPath"):
            # 晚发生的 post-run 错误也必须进入报告，不能只信投放时的旧检查点。
            record.update(read_trial(Path(record["trialResultPath"]), plan, record))
    output.mkdir(parents=True, exist_ok=False)
    comparisons = [
        paired_bootstrap(records, left, right, plan["passThreshold"])
        for left, right in COMPARISONS
        if left in plan["variants"] and right in plan["variants"]
    ]
    grouped = {
        variant: aggregate(
            {**plan, "slots": [s for s in plan["slots"] if s["variant"] == variant]},
            [r for r in records if r["variant"] == variant],
        )
        for variant in plan["variants"]
    }
    summary = {
        "schemaVersion": 2,
        "planHash": plan["hash"],
        "suite": plan["suite"],
        **aggregate(plan, records),
        "byVariant": grouped,
        "pairedComparisons": comparisons,
        "stopReason": state.get("stopReason"),
        "trials": records,
        "reproduction": plan,
    }
    (output / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2, allow_nan=False)
    )
    keys = sorted({key for record in records for key in record})
    with (output / "trials.csv").open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=keys)
        writer.writeheader()
        writer.writerows(
            {
                key: json.dumps(value, ensure_ascii=False)
                if isinstance(value, (dict, list))
                else value
                for key, value in record.items()
            }
            for record in records
        )
    text = [
        f"# Anywork Harbor 评测报告（{plan['suite']}）",
        "",
        f"计划摘要：`{plan['hash']}`。已投放 {len(records)} / {len(plan['slots'])}。",
        "",
        "| 组 | 有效样本平均分 | 全投放成功交付率 | 有效 / 无效 | 标准费用 USD | 已知标准费用 USD | 实际费用 USD |",
        "| --- | ---: | ---: | --- | ---: | ---: | ---: |",
    ]
    for variant, result in grouped.items():
        text.append(
            f"| {variant} | {result['validRewardMean']} | {result['deliveryRate']} | "
            f"{result['valid']} / {result['invalid']} | {result['costUsd']} | "
            f"{result['knownCostUsd']} | {result['actualCostUsd']} |"
        )
    if plan["suite"] == "dev":
        text.extend([
            "", "## 分题实测", "",
            "| 任务 | 组 | 有效奖励 | 解题 ms | 主线程峰值输入 | 全部输入 | 命中缓存 | 线程角色（含主线程） |",
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |",
        ])
        for r in records:
            members = (r.get("collaboration") or {}).get("threads", [])
            roles = ", ".join(t.get("role") or "?" for t in members) or "—"
            peak = next((t["peakInputTokens"] for t in members if t["parentThreadId"] is None), None)
            tokens = r.get("tokens") or {}
            text.append(
                f"| {r['taskId']} | {r['variant']} | {r['reward'] if r.get('rewardValid') else '—'} | "
                f"{r.get('timing', {}).get('harborAgentMs')} | {peak} | {tokens.get('input')} | "
                f"{tokens.get('cachedInput')} | {roles} |"
            )
        text.extend([
            "", "## 验证效率", "",
            "| 任务 | 组 | 检查 / 构建 / 测试 | 重复构建 | 锁等待 | 验收报告 / 要求返修 | 共享执行者检查人数 / 检查次数 / 测试次数 | 主代理重复验收 |",
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |",
        ])
        for r in records:
            stats = (r.get("collaboration") or {}).get("validation") or {}
            values = [
                " / ".join(str(stats.get(key, "—")) for key in group)
                for group in (
                    ("checkCalls", "buildCalls", "testCalls"),
                    ("repeatedBuildCalls",), ("buildLockWaitCalls",),
                    ("reviewReports", "needsChangesReports"),
                    ("sharedCheckingExecutors", "sharedExecutorCheckCalls", "sharedExecutorTestCalls"),
                    ("rootRepeatedReviewerCalls",),
                )
            ]
            text.append(f"| {r['taskId']} | {r['variant']} | " + " | ".join(values) + " |")
        text.extend(["", "按可识别的命令回执计数。重复参数可能对应不同版本，不能据此认定浪费。缺少原生统计时显示 —。"])
    text.extend(
        [
            "",
            "主费用指标使用 Standard；Actual 独立列出，不回退、不相加。未知值显示为 null，不作为零费用。无成功样本时，成功一次的费用不适用。",
            "延迟仅统计有效成功样本；超时按截尾单列。导出封口耗时属于关闭区间，不重复相加。",
            "S/B 对照是否允许委派，A/B 对照执行框架。少于十个独立任务不作稳定性结论。",
            "全部逐次结果、模型/用途用量、阶段耗时、失败原因和复现身份见 summary.json 与 trials.csv。",
        ]
    )
    (output / "report.md").write_text("\n".join(text) + "\n")
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    summarize(args.input, args.output)
    return 0
