import json

import pytest
from conftest import rewrite_events

from anywork_harbor.artifacts import read_and_validate_run_artifacts
from anywork_harbor.errors import AnywkArtifactError


def test_complete_archive_and_exact_content(archive):
    artifacts = read_and_validate_run_artifacts(archive, expected_exit=0)
    assert artifacts.complete
    tool = next(
        e
        for e in artifacts.events
        if e["type"] == "completion"
        and e["threadId"] == "thread-child-1"
        and e["data"]["atom"]["entityKind"] == "toolCall"
    )
    output = artifacts.originals[tool["eventSeq"]].contents["/result"]
    assert output["role"] == "toolOutput"
    assert artifacts.content(output) == b"A" * 1024


@pytest.mark.parametrize(
    "fault",
    [
        "missingResult",
        "wrongRun",
        "badHash",
        "badContent",
        "unsealed",
        "sequence",
        "duplicateBill",
        "missingReceiptCut",
        "badParent",
        "badCut",
        "spawn",
        "badSummary",
        "shutdown",
        "schema",
        "legacyResult",
        "legacyOutcome",
        "nonExecutionError",
        "missingSettlement",
        "unconfirmedPersistence",
        "symlink",
        "middleLine",
    ],
)
def test_reject_corrupted_success(archive, tmp_path, fault):
    result = json.loads((archive / "result.json").read_text())
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    if fault == "missingResult":
        (archive / "result.json").unlink()
    elif fault == "wrongRun":
        result["runId"] = "00000000-0000-0000-0000-000000000000"
    elif fault == "badHash":
        result["trace"]["eventsSha256"] = "0" * 64
    elif fault == "badContent":
        next((archive / "contents").iterdir()).write_bytes(b"corrupt")
    elif fault == "unsealed":
        events.pop()
    elif fault == "sequence":
        events[1]["eventSeq"] = events[0]["eventSeq"]
    elif fault == "duplicateBill":
        events.insert(5, events[4])
    elif fault == "missingReceiptCut":
        next(event for event in events if event["type"] == "inferenceFinished")["source"][
            "effectSeq"
        ] = None
    elif fault == "badParent":
        events[3]["data"]["parentAgentId"] = "wrong"
    elif fault == "badCut":
        events[-1]["data"]["members"][0]["throughEffectSeq"] += 1
    elif fault == "spawn":
        events[3]["data"]["spawnToolCallId"] = "missing-spawn"
    elif fault == "badSummary":
        result["usage"]["byThread"][0]["summary"]["totals"]["inputTokens"] = 999
    elif fault == "shutdown":
        result["shutdown"]["outcome"] = "failed"
    elif fault == "schema":
        result["schemaVersion"] = 1
    elif fault == "legacyResult":
        result["schemaVersion"] = 4
    elif fault == "legacyOutcome":
        result["outcome"] = "completed"
    elif fault == "nonExecutionError":
        result["executionError"] = {
            "stage": "shutdown",
            "code": "test",
            "message": "test",
            "turnFailure": None,
        }
    elif fault == "missingSettlement":
        result["settlement"]["members"].pop()
    elif fault == "unconfirmedPersistence":
        result["artifacts"]["requiredPersistence"][0]["status"] = "unconfirmed"
    elif fault == "symlink":
        content = next((archive / "contents").iterdir())
        external = tmp_path / "external"
        content.rename(external)
        content.symlink_to(external)
    elif fault == "middleLine":
        raw = (archive / "events.jsonl").read_bytes().splitlines(keepends=True)
        raw[3] = b"broken\n"
        (archive / "events.jsonl").write_bytes(b"".join(raw))
    if fault in (
        "unsealed",
        "sequence",
        "duplicateBill",
        "missingReceiptCut",
        "badParent",
        "badCut",
        "spawn",
    ):
        rewrite_events(archive, events, result, renumber=fault != "sequence")
    elif fault not in ("missingResult", "middleLine"):
        (archive / "result.json").write_text(json.dumps(result))
    with pytest.raises(AnywkArtifactError, match="连续序号" if fault == "sequence" else None):
        read_and_validate_run_artifacts(archive, require_success=False, expected_exit=0)


def test_partial_last_line_is_never_complete(archive):
    result = json.loads((archive / "result.json").read_text())
    result.update(traceComplete=False, executionOutcome="cancelled", exitCode=12)
    result["artifacts"].update(
        status="partial", coverageReasons=[{"code": "traceSeal", "threadId": None}]
    )
    result["trace"]["sealed"] = False
    result["trace"]["eventsSha256"] = None
    (archive / "result.json").write_text(json.dumps(result))
    raw = (archive / "events.jsonl").read_bytes().splitlines(keepends=True)
    (archive / "events.jsonl").write_bytes(b"".join(raw[:-1]) + b'{"unfinished"')
    partial = read_and_validate_run_artifacts(archive, require_success=False, expected_exit=12)
    assert not partial.complete
    with pytest.raises(AnywkArtifactError):
        read_and_validate_run_artifacts(archive)


def test_partial_archive_preserves_billing_without_fabricating_effect_position(archive):
    result = json.loads((archive / "result.json").read_text())
    events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
    events = [event for event in events if event["type"] not in {"runSealed", "threadSealed"}]
    receipt = next(event for event in events if event["type"] == "inferenceFinished")
    receipt["source"]["effectSeq"] = None
    result.update(traceComplete=False, exitCode=12)
    result["trace"]["sealed"] = False
    result["artifacts"].update(
        status="partial", coverageReasons=[{"code": "traceSeal", "threadId": None}]
    )
    rewrite_events(archive, events, result, renumber=True)
    partial = read_and_validate_run_artifacts(archive, require_success=False, expected_exit=12)
    assert not partial.complete
    assert (
        next(event for event in partial.events if event["type"] == "inferenceFinished") == receipt
    )


def test_pre_root_startup_failure_has_no_required_artifacts(archive):
    result = json.loads((archive / "result.json").read_text())
    result.update(
        rootThreadId=None,
        executionOutcome=None,
        exitCode=2,
        finalText=None,
        usage=None,
        traceComplete=False,
        usageComplete=False,
        costComplete=False,
        executionError={
            "stage": "startup",
            "code": "Configuration",
            "message": "invalid configuration",
            "turnFailure": None,
        },
    )
    result["shutdown"]["outcome"] = "notStarted"
    result["trace"]["sealed"] = False
    result["settlement"] = {"status": "notApplicable", "members": []}
    result["artifacts"].update(status="notApplicable", requiredPersistence=[])
    start = json.loads((archive / "events.jsonl").read_text().splitlines()[0])
    rewrite_events(archive, [start], result)

    artifacts = read_and_validate_run_artifacts(archive, require_success=False, expected_exit=2)
    assert not artifacts.complete
    assert artifacts.result["executionError"]["stage"] == "startup"
    assert artifacts.result["artifacts"]["status"] == "notApplicable"


def test_cancelled_inference_export_contract():
    from anywork_harbor.artifacts import _validators

    validators = _validators()
    for schema, name, data in [
        ("native", "UsageIssue", {"field": "output", "reason": "nonTerminalSample"}),
        (
            "events",
            "ModelRecoveryNotice",
            {
                "failureKind": None,
                "reason": None,
                "retryCount": 0,
                "maxRetries": 5,
                "effectiveWaitMillis": None,
                "phase": "cancelled",
            },
        ),
    ]:
        validator = validators[schema]
        validator.evolve(schema={"$ref": f"{validator.schema['$id']}#/$defs/{name}"}).validate(data)
