import json

import pytest
from conftest import rewrite_events
from harbor.models.trial.result import TrialResult

from anywork_harbor.benchmark import atomic_json
from anywork_harbor.summarize import read_trial, summarize


def trial_document(tmp_path, archive=None):
    trial = tmp_path / "trial"
    (trial / "agent").mkdir(parents=True)
    if archive:
        archive.rename(trial / "agent/native")
        (trial / "agent/adapter.json").write_text(
            json.dumps({"artifactValidation": "passed", "cliExitCode": 0})
        )
    document = TrialResult.model_validate(
        {
            "task_name": "test",
            "trial_name": "trial",
            "trial_uri": trial.as_uri(),
            "task_id": {"path": str(tmp_path / "task")},
            "task_checksum": "synthetic",
            "config": {"task": {"path": str(tmp_path / "task")}},
            "agent_info": {"name": "test", "version": "1"},
            "verifier_result": {"rewards": {"reward": 1}},
            # 故意与原生产物不同，防止报告误用 Harbor 已转 float 的单维数值。
            "agent_result": {"cost_usd": 999, "model_usage": {"test": {"cost_usd": 999}}},
        }
    )
    path = trial / "result.json"
    path.write_text(document.model_dump_json())
    return path


@pytest.mark.parametrize("unknown_dimension", [None, "standard", "actual"])
def test_trial_report_preserves_independent_completeness_and_exact_artifacts(
    tmp_path, archive, unknown_dimension
):
    if unknown_dimension:
        result = json.loads((archive / "result.json").read_text())
        dimension = result["usage"]["costs"][unknown_dimension]
        dimension.update(incomplete=True, unknownCalls=1)
        result["costComplete"] = False
        events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
        events[-1]["data"]["costComplete"] = False
        rewrite_events(archive, events, result)
    path = trial_document(tmp_path, archive)
    plan = {
        "rewardKey": "reward",
        "variants": ["B"],
        "accountId": "fixture",
        "nativeModel": "vendor/golden-model",
        "passThreshold": 1,
        "hash": "test",
        "suite": "smoke",
        "slots": [{"variant": "B"}],
    }
    record = read_trial(path, plan, {"variant": "B"})
    assert record["rewardValid"]
    assert record["costUsd"] == (None if unknown_dimension == "standard" else "0.007")
    assert record["actualCostUsd"] == (None if unknown_dimension == "actual" else "0")
    assert record["knownCostUsd"] == "0.007"
    assert record["costComplete"] == (unknown_dimension != "standard")
    assert record["actualCostComplete"] == (unknown_dimension != "actual")
    assert (
        record["purposeUsage"][0]["calls"][0]["billingContext"]["billingPolicy"]["kind"]
        == "subscription"
    )
    source, output = tmp_path / "source", tmp_path / "report"
    source.mkdir()
    plan["suite"] = "dev"
    record.update(variant="B", taskId="test")
    atomic_json(source / "plan.json", plan)
    atomic_json(source / "checkpoint.json", {"planHash": "test", "slots": {"trial": record}})
    report = summarize(source, output)
    persisted = json.loads((output / "summary.json").read_text())
    assert persisted == report
    assert report["schemaVersion"] == 2
    assert report["costUsd"] == record["costUsd"]
    assert report["actualCostUsd"] == record["actualCostUsd"]
    assert "actualCostUsd" in (output / "trials.csv").read_text()
    markdown = (output / "report.md").read_text()
    assert "实际费用 USD" in markdown
    assert "## 验证效率" in markdown
    assert persisted["trials"][0]["collaboration"]["validation"]["reviewReports"] == 0


def test_unclassified_baseline_cost_is_diagnostic_not_standard_or_actual(tmp_path):
    path = trial_document(tmp_path)
    record = read_trial(path, {"rewardKey": "reward"}, {"variant": "A"})
    assert record["rewardValid"]
    assert record["costUsd"] is None
    assert record["actualCostUsd"] is None
    assert record["baselineReportedCostUsd"] == "999.0"
    assert record["pricingComparability"] == "baselineUnclassified"
    json.dumps(record, allow_nan=False)


def test_complete_archive_does_not_validate_reward_after_shutdown_failure(tmp_path, archive):
    path = trial_document(tmp_path, archive)
    result_path = path.parent / "agent/native/result.json"
    result = json.loads(result_path.read_text())
    result["exitCode"] = 13
    result["shutdown"]["outcome"] = "degraded"
    result_path.write_text(json.dumps(result))
    (path.parent / "agent/adapter.json").write_text(
        json.dumps({"artifactValidation": "passed", "cliExitCode": 13})
    )

    record = read_trial(
        path,
        {"rewardKey": "reward", "accountId": "fixture", "nativeModel": "vendor/golden-model"},
        {"variant": "B"},
    )
    assert record["executionOutcome"] == "completed"
    assert record["artifactValidation"] == "passed"
    assert record["shutdownHealth"] == "degraded"
    assert record["reward"] == 1
    assert not record["rewardValid"]
    assert "anywkInfrastructureError" in record["invalidReason"]


@pytest.mark.parametrize("root", ["vendor/golden-model", "unexpected"])
def test_autonomous_delegation_still_checks_main_model(tmp_path, archive, root):
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    for event in events:
        if event["type"] == "inferenceFinished":
            event["data"]["auxiliary"] = False
    rewrite_events(archive, events)
    path = trial_document(tmp_path, archive)
    plan = {
        "rewardKey": "reward", "automaticChildren": True, "accountId": "fixture",
        "nativeModel": root, "effort": None,
    }
    record = read_trial(path, plan, {"variant": "B"})
    assert ("fixedModelRouteMismatch" in record["invalidReason"]) == (root == "unexpected")
