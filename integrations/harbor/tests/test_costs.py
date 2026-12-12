import json
from pathlib import Path

import pytest
from conftest import rewrite_events
from harbor.models.agent.context import AgentContext

from anywork_harbor.artifacts import _validators, read_and_validate_run_artifacts
from anywork_harbor.costs import summarize_costs
from anywork_harbor.errors import AnywkArtifactError
from anywork_harbor.summarize import aggregate
from anywork_harbor.trajectory import convert_run_to_atif, populate_context


def dimension(estimated=(), confirmed=(), *, zeros=0, unknown=0, incomplete=False):
    return {
        "estimatedCosts": [
            {"currency": currency, "amount": amount} for currency, amount in estimated
        ],
        "confirmedCosts": [
            {"currency": currency, "amount": amount} for currency, amount in confirmed
        ],
        "cacheSavings": [],
        "knownCalls": len(estimated) + len(confirmed),
        "zeroCalls": zeros,
        "unknownCalls": unknown,
        "incomplete": incomplete,
    }


def test_current_archive_and_unchanged_v4_events_validate_with_packaged_schemas(archive):
    golden = (
        Path(__file__).resolve().parents[3] / "code/pl-studio-run-export/tests/fixtures/run-export/v4"
    )
    validators = _validators()
    for kind, filename in (("run", "run.json"), ("result", "result.json")):
        validators[kind].validate(json.loads((archive / filename).read_text()))
    for line in (golden / "events.jsonl").read_text().splitlines():
        validators["events"].validate(json.loads(line))


@pytest.mark.parametrize(
    "summary, expected, known",
    [
        (dimension((("USD", "10"),)), "10", "10"),
        (dimension(zeros=2), "0", "0"),
        (dimension(unknown=1), None, None),
        (dimension(), None, None),
        (None, None, None),
        (dimension((("USD", "0.1"),), unknown=1), None, "0.1"),
        (dimension((("USD", "0.1"),), incomplete=True), None, "0.1"),
        (dimension((("EUR", "2"),)), None, None),
        (dimension((("USD", "1"), ("EUR", "2"))), None, "1"),
        (dimension((("USD", "0.1"),), (("USD", "0.2"),)), "0.3", "0.3"),
        (dimension((("USD", "-0.1"),), (("USD", "0.2"),)), "0.1", "0.1"),
    ],
)
def test_dimension_unknown_empty_zero_partial_and_currency_semantics(summary, expected, known):
    costs = summarize_costs({"standard": summary, "actual": dimension(zeros=1)})
    assert costs["standard"]["costUsd"] == expected
    assert costs["standard"]["knownCostUsd"] == known
    assert costs["actual"]["costUsd"] == "0"
    assert costs["standard"]["nativeSummary"] == summary


def test_report_exact_long_decimal_totals_separate_actual_and_currencies():
    # 独立十进制手算期望：超过 Decimal 默认 28 位精度，且 float 无法保留尾数。
    amounts = (
        "1234567890123456789012345678.1234567890123456789012345678",
        "0.0000000000000000000000000001",
    )
    records = [
        {
            "rewardValid": True,
            "reward": 1,
            "costs": summarize_costs(
                {"standard": dimension((("USD", amount),)), "actual": dimension(zeros=1)}
            ),
        }
        for amount in amounts
    ]
    result = aggregate({"slots": [1, 2], "passThreshold": 1}, records)
    assert result["costUsd"] == "1234567890123456789012345678.1234567890123456789012345679"
    assert result["actualCostUsd"] == "0"
    assert result["costMetric"] == "standard"
    assert result["costs"]["standard"]["amounts"][0]["estimatedAmount"] == result["costUsd"]
    records[0]["costs"] = summarize_costs(
        {"standard": dimension((("EUR", "2"),)), "actual": dimension((("USD", "9"),))}
    )
    result = aggregate({"slots": [1, 2], "passThreshold": 1}, records)
    assert result["costUsd"] is None
    assert result["actualCostUsd"] == "9"
    assert {a["currency"] for a in result["costs"]["standard"]["amounts"]} == {"EUR", "USD"}
    assert result["knownCostUsd"] == amounts[1]
    assert result["unknownCostRate"] == 0.5


def test_report_has_no_known_zero_without_any_known_records():
    result = aggregate({"slots": [1], "passThreshold": 1}, [{"costs": summarize_costs(None)}])
    assert result["costUsd"] is None
    assert result["knownCostUsd"] is None
    assert result["actualCostUsd"] is None
    assert result["knownActualCostUsd"] is None


@pytest.mark.parametrize(
    ("target", "version"),
    [("run", 3), ("run", 5), ("events", 3), ("events", 5), ("result", 4), ("result", 6)],
)
def test_reject_old_and_future_versions_at_each_boundary(archive, target, version):
    if target == "events":
        events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
        events[0]["schemaVersion"] = version
        rewrite_events(archive, events)
    else:
        path = archive / f"{target}.json"
        value = json.loads(path.read_text())
        value["schemaVersion"] = version
        path.write_text(json.dumps(value))
    with pytest.raises(AnywkArtifactError, match="schema"):
        read_and_validate_run_artifacts(archive)


@pytest.mark.parametrize("amount", [0.1, "0.10", "1e-3", "NaN", "-0", "01", "0.0"])
def test_reject_noncanonical_decimal_on_native_and_summary_boundaries(archive, amount):
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    bill = next(e["data"]["billing"] for e in events if e["type"] == "inferenceFinished")
    bill["accounting"]["costs"]["standard"]["value"]["amount"]["amount"] = amount
    rewrite_events(archive, events)
    with pytest.raises(AnywkArtifactError, match="schema"):
        read_and_validate_run_artifacts(archive)
    result = json.loads((archive / "result.json").read_text())
    result["usage"]["costs"]["standard"]["estimatedCosts"][0]["amount"] = amount
    assert not _validators()["result"].is_valid(result)


@pytest.mark.parametrize("fault", ["missingDimension", "oldPricing", "oldTotals", "billingContext"])
def test_reject_legacy_or_incomplete_v4_shapes(archive, fault):
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    bill = next(e["data"]["billing"] for e in events if e["type"] == "inferenceFinished")
    if fault == "missingDimension":
        del bill["accounting"]["costs"]["actual"]
    elif fault == "oldPricing":
        bill["accounting"]["pricing"] = {"kind": "noCharge"}
    elif fault == "billingContext":
        bill["billingContext"]["billingPolicy"] = {"kind": "subscription"}
    else:
        result = json.loads((archive / "result.json").read_text())
        result["usage"]["totals"]["estimatedCostUsd"] = 0.007
        (archive / "result.json").write_text(json.dumps(result))
    if fault != "oldTotals":
        rewrite_events(archive, events)
    with pytest.raises(AnywkArtifactError, match="schema"):
        read_and_validate_run_artifacts(archive)


def test_standard_unknown_never_falls_back_to_actual_zero_in_harbor(archive):
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    for event in events:
        if event["type"] == "inferenceFinished":
            event["data"]["billing"]["accounting"]["costs"]["standard"]["value"] = {
                "kind": "unknown",
                "reason": "missingPrice",
            }
    result = json.loads((archive / "result.json").read_text())
    result["usage"]["costs"]["standard"] = dimension(unknown=2, incomplete=True)
    result["costComplete"] = False
    events[-1]["data"]["costComplete"] = False
    rewrite_events(archive, events, result)
    artifacts = read_and_validate_run_artifacts(archive)
    trajectory = convert_run_to_atif(artifacts)
    context = AgentContext()
    populate_context(context, artifacts, trajectory, {})
    assert context.cost_usd is None
    assert context.model_usage["vendor/golden-model"].cost_usd is None
    assert trajectory.final_metrics.total_cost_usd is None
    assert context.metadata["costs"]["actual"]["costUsd"] == "0"
    assert trajectory.steps[-1].extra["billing"]["billingContext"]["billingPolicy"] == {
        "kind": "subscription",
        "overage": {"kind": "included"},
    }


def test_model_usage_aggregates_decimal_receipts_before_harbor_float_boundary(archive):
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    for event, amount in zip(
        (e for e in events if e["type"] == "inferenceFinished"), ("0.1", "0.2")
    ):
        event["data"]["billing"]["accounting"]["costs"]["standard"]["value"]["amount"]["amount"] = (
            amount
        )
    rewrite_events(archive, events)
    artifacts = read_and_validate_run_artifacts(archive)
    context = AgentContext()
    populate_context(context, artifacts, convert_run_to_atif(artifacts), {})
    assert context.model_usage["vendor/golden-model"].cost_usd == 0.3
