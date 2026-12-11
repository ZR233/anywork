"""从 Harbor 运行目录生成脱敏、可提交代码库的历史评测报告（schemaVersion=1）。"""

from __future__ import annotations

import argparse
import json
import os
import re
import statistics
from datetime import UTC, datetime
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker

from .artifacts import read_json
from .diagnostics import aggregate_diagnostics, aggregate_tokens
from .pricing import PricingTable
from .summarize import aggregate, paired_bootstrap, read_trial

REPO_ROOT = Path(__file__).resolve().parents[4]
HISTORY_SCHEMA_PATH = REPO_ROOT / "benchmarks/harbor/schema/history-report.v1.schema.json"
DEFAULT_REPORTS_DIR = REPO_ROOT / "benchmarks/harbor/reports"

SENSITIVE_PATTERNS = (
    re.compile(r"(?:^|[\s\"'(=])/(?:home|Users|root|tmp|var|private)/"),
    re.compile(r"[A-Za-z]:\\(?:Users|Windows|Program Files)\\", re.IGNORECASE),
    re.compile(r"\b(?:sk-[A-Za-z0-9_-]{12,}|gh[pous]_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_-]{20,})\b"),
    re.compile(r"\bBearer\s+[A-Za-z0-9._-]{12,}\b", re.IGNORECASE),
)


def assert_sanitized(value, path: str = "$") -> None:
    if isinstance(value, dict):
        for key, item in value.items():
            assert_sanitized(item, f"{path}.{key}")
    elif isinstance(value, list):
        for index, item in enumerate(value):
            assert_sanitized(item, f"{path}[{index}]")
    elif isinstance(value, str):
        for pattern in SENSITIVE_PATTERNS:
            if pattern.search(value):
                raise ValueError(f"脱敏检查失败：字段 {path} 疑似包含本机路径或凭据")


def validate_history_report(report: dict, schema_path: Path | None = None) -> None:
    target = schema_path or HISTORY_SCHEMA_PATH
    schema = read_json(target)
    validator = Draft202012Validator(schema, format_checker=FormatChecker())
    errors = sorted(validator.iter_errors(report), key=lambda err: list(err.path))
    if errors:
        first = errors[0]
        location = ".".join(str(part) for part in first.path) or "$"
        raise ValueError(f"历史报告不符合 schema（{location}）：{first.message}")
    assert_sanitized(report)


def _cost_summary(summary: dict) -> dict:
    return {
        "standardUsd": summary.get("costUsd"),
        "knownStandardUsd": summary.get("knownCostUsd"),
        "actualUsd": summary.get("actualCostUsd"),
        "knownActualUsd": summary.get("knownActualCostUsd"),
        "referenceUsd": summary.get("referenceCostUsd"),
        "knownReferenceUsd": summary.get("knownReferenceCostUsd"),
        "baselineReportedUsd": summary.get("baselineReportedCostUsd"),
    }


def _task_summary(plan: dict, task_id: str, records: list[dict]) -> dict:
    valid = [r for r in records if r.get("rewardValid")]
    successes = [r for r in valid if r["reward"] >= plan["passThreshold"]]
    wall_values = [
        (r.get("timing") or {}).get("harborAgentMs") or (r.get("timing") or {}).get("agentWallMs")
        for r in records
    ]
    wall_present = [v for v in wall_values if isinstance(v, (int, float))]
    agg = aggregate({**plan, "slots": records}, records)
    return {
        "taskId": task_id,
        "scheduled": len(records),
        "valid": len(valid),
        "successes": len(successes),
        "deliveryRate": len(successes) / len(records) if records else None,
        "validRewardMean": statistics.mean(r["reward"] for r in valid) if valid else None,
        "timeouts": sum(bool(r.get("timedOut")) for r in records),
        "wallMsMean": statistics.mean(wall_present) if wall_present else None,
        "tokens": aggregate_tokens(records),
        "costs": _cost_summary(agg),
        "diagnostics": aggregate_diagnostics(records),
    }


def _primary_latency(summary: dict) -> dict:
    latency = summary.get("latency") or {}
    harbor_lat = latency.get("harborAgentMs") or {"n": 0, "p50": None, "p95": None}
    native_lat = latency.get("agentWallMs") or {"n": 0, "p50": None, "p95": None}
    return harbor_lat if harbor_lat.get("n", 0) > 0 else native_lat


def build_history_report(
    source: Path,
    *,
    note: str | None = None,
    recorded_at: str | None = None,
    pricing_file: Path | None = None,
) -> dict:
    plan = read_json(source / "plan.json")
    state = read_json(source / "checkpoint.json")
    if state["planHash"] != plan["hash"]:
        raise ValueError("检查点与计划身份不一致")
    pricing_path = pricing_file or (Path(plan["pricingFile"]) if plan.get("pricingFile") else None)
    pricing = PricingTable.from_file(pricing_path)
    records = list(state["slots"].values())
    for record in records:
        if record.get("trialResultPath"):
            record.update(read_trial(Path(record["trialResultPath"]), plan, record, pricing=pricing))

    if recorded_at is None:
        recorded_at = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")

    task_ids = [task["id"] for task in plan["tasks"]]
    variants_out = []
    for variant in plan["variants"]:
        variant_slots = [s for s in plan["slots"] if s["variant"] == variant]
        variant_records = [r for r in records if r.get("variant") == variant]
        agg = aggregate({**plan, "slots": variant_slots}, variant_records)
        is_baseline = variant == "A"
        observed_version = next(
            (r.get("agentVersion") for r in variant_records if r.get("agentVersion")), None
        )
        if is_baseline:
            agent_name = plan.get("baselineAgent") or "codex"
            version = observed_version or plan.get("baselineVersion")
            git_commit = None
            mode = None
            conn_mode = "baseline"
        else:
            agent_name = "anywork"
            binary = plan.get("binary") or {}
            version = observed_version or binary.get("version")
            git_commit = binary.get("gitCommit")
            mode = plan.get("mode")
            conn_mode = "direct" if plan.get("connectionMode") == "direct" else "profile"

        task_rows = [
            _task_summary(
                plan,
                task_id,
                [r for r in variant_records if r.get("taskId") == task_id],
            )
            for task_id in task_ids
        ]
        variants_out.append(
            {
                "variant": variant,
                "agent": agent_name,
                "version": version,
                "gitCommit": git_commit,
                "mode": mode,
                "connectionMode": conn_mode,
                "planned": agg["planned"],
                "scheduled": agg["scheduled"],
                "valid": agg["valid"],
                "invalid": agg["invalid"],
                "successes": agg["successes"],
                "timeouts": agg["timeouts"],
                "deliveryRate": agg["deliveryRate"],
                "validRewardMean": agg["validRewardMean"],
                "latencyMs": _primary_latency(agg),
                "tokens": agg["tokens"],
                "costs": _cost_summary(agg),
                "diagnostics": agg["diagnostics"],
                "tasks": task_rows,
            }
        )

    comparisons = [
        {
            "left": comp["left"],
            "right": comp["right"],
            "nTasks": comp["nTasks"],
            "missingPairs": comp["missingPairs"],
            "meanRewardDifference": comp["meanRewardDifference"],
            "interval95": comp["interval95"],
            "stableConclusionAllowed": comp["stableConclusionAllowed"],
        }
        for left, right in (("A", "B"), ("B", "C"), ("C", "D"))
        if left in plan["variants"] and right in plan["variants"]
        for comp in (paired_bootstrap(records, left, right, plan["passThreshold"]),)
    ]

    clean_note = note.strip() if isinstance(note, str) and note.strip() else None
    report = {
        "schemaVersion": 1,
        "runId": state.get("launcherRunId") or plan["planId"],
        "recordedAt": recorded_at,
        "suite": plan["suite"],
        "taskSelection": plan.get("taskSelection", "canonical"),
        "dataset": plan.get("dataset"),
        "planHash": plan["hash"],
        "harborCommit": plan["harborCommit"],
        "attempts": plan["attempts"],
        "passThreshold": plan["passThreshold"],
        "model": plan["model"],
        "effort": plan.get("effort"),
        "pricingTableVersion": (
            pricing.version if pricing is not None else plan.get("pricingTableVersion")
        ),
        "note": clean_note,
        "taskIds": task_ids,
        "variants": variants_out,
        "pairedComparisons": comparisons,
    }
    validate_history_report(report)
    return report


def default_report_path(report: dict, root: Path = DEFAULT_REPORTS_DIR) -> Path:
    stamp = report["recordedAt"]
    year = stamp[:4]
    compact = re.sub(r"[^0-9]", "", stamp)[:14]
    variant_tag = "-".join(v["variant"].lower() for v in report["variants"])
    short_id = re.sub(r"[^a-zA-Z0-9]", "", report["runId"])[:8] or "run"
    filename = f"{compact}-{report['suite']}-{variant_tag}-{short_id}.json"
    return root / year / filename


def publish_report(
    source: Path,
    *,
    output: Path | None = None,
    reports_root: Path = DEFAULT_REPORTS_DIR,
    note: str | None = None,
    recorded_at: str | None = None,
    pricing_file: Path | None = None,
) -> Path:
    report = build_history_report(
        source, note=note, recorded_at=recorded_at, pricing_file=pricing_file
    )
    destination = output if output is not None else default_report_path(report, reports_root)
    if destination.is_dir():
        destination = default_report_path(report, destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    temporary = destination.with_suffix(destination.suffix + ".tmp")
    with temporary.open("w", encoding="utf-8", newline="\n") as stream:
        json.dump(report, stream, ensure_ascii=False, indent=2, allow_nan=False)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    temporary.replace(destination)
    return destination


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, required=True, help="anywk-bench run 输出目录")
    parser.add_argument(
        "--output",
        type=Path,
        help="目标文件或报告根目录；省略时写入 benchmarks/harbor/reports/<YYYY>/",
    )
    parser.add_argument("--note", help="本次基准说明（将显示在图表 Tooltip 与记录表中）")
    parser.add_argument("--recorded-at", help="显式 UTC 时间戳（YYYY-MM-DDTHH:MM:SSZ）")
    parser.add_argument("--pricing-file", type=Path, help="覆盖参考单价表 JSON 路径")
    args = parser.parse_args(argv)
    written = publish_report(
        args.input,
        output=args.output,
        note=args.note,
        recorded_at=args.recorded_at,
        pricing_file=args.pricing_file,
    )
    print(written)
    return 0
