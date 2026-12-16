import json
from copy import deepcopy

from anywork_harbor.artifacts import CompletionOriginal, read_and_validate_run_artifacts
from anywork_harbor.diagnostics import (
    _activity_ms,
    _agent_once_timing,
    aggregate_diagnostics,
    extract_baseline_metrics,
    extract_native_metrics,
)
from anywork_harbor.pricing import PricingTable
from anywork_harbor.trajectory import convert_run_to_atif


def test_tool_handoffs_nested_calls_and_retries_are_distinct(archive):
    artifacts = read_and_validate_run_artifacts(archive)
    root = "thread-root"
    bill = next(
        e for e in artifacts.events if e["type"] == "inferenceFinished" and e["threadId"] == root
    )
    bill["data"]["auxiliary"] = False
    billing = bill["data"]["billing"]
    billing["modelId"] = "deepseek-flash"
    billing["inferenceId"] = "sub-attempt:5:子:a:1"
    billing["attempt"] = {"coreAttemptId": "子:a", "generation": 1, "outcome": "succeeded"}
    # An earlier failed generation arrives last. It must retain its cost but receive no tools.
    retry = deepcopy(bill)
    retry["data"]["billing"]["inferenceId"] = "sub-attempt:5:子:a:0"
    retry["data"]["billing"]["attempt"].update(generation=0, outcome="failed")
    costs = retry["data"]["billing"]["accounting"]["costs"]
    costs["standard"]["value"]["amount"]["amount"] = "0.015"
    # Keep the registered child and its bill. Supply the same call ID in both threads.
    artifacts.events[:] = [e for e in artifacts.events if e["type"] != "completion"]
    artifacts.events.append(retry)
    artifacts.originals.clear()

    def tool(call_id, name, state, thread=root, **fields):
        seq = len(artifacts.events) + 1
        payload = {"type": "tool", "data": {"state": {"kind": state}}, **fields}
        atom = {"entityKind": "toolCall", "tool": {"callId": call_id, "name": name}}
        header = {"attemptId": None, "callId": call_id}
        artifacts.events.append(
            {
                "eventSeq": seq,
                "threadId": thread,
                "type": "completion",
                "data": {"atom": atom, "header": {"event": header}},
            }
        )
        artifacts.originals[seq] = CompletionOriginal(payload, {})

    tool("model-call:5:子:a:3:x:y", "api", "succeeded", arguments='{}')
    tool("nested:one", "exec", "failed", command="private command")
    tool("nested:two", "exec", "cancelled", command="private command")
    tool("nested:one", "exec", "succeeded", thread="thread-child-1", command="private command")
    tool("model-call:5:子:a:4:test", "run_code", "backgroundStarted", thread="thread-child-1")
    tool("model-call:5:子:a:4:test", "run_code", "succeeded", thread="thread-child-1")
    # A nested one-shot call has start time only in the execution lifecycle.
    tool("nested:audit", "agent_once", "succeeded")
    artifacts.events[-1]["data"]["atom"]["finishedAt"] = 3200
    artifacts.events.append(
        {
            "type": "executionLifecycle",
            "threadId": root,
            "data": {
                "facts": [
                    {
                        "eventKind": "tool_called",
                        "head": {"tool": {"callId": "nested:audit"}},
                        "occurredAt": 1100,
                    }
                ]
            },
        }
    )
    result = extract_native_metrics(artifacts, pricing=PricingTable.from_file())
    diagnostic = result["diagnostics"]
    assert diagnostic["toolCalls"] == 6
    assert diagnostic["toolErrorCalls"] == 1
    assert diagnostic["toolErrorRate"] == 1 / 6
    assert diagnostic["runCodeCalls"] == 1
    assert diagnostic["discoverOnlyInferences"] == 1
    assert diagnostic["discoverCostShare"] == 0.25
    tree = result["collaboration"]
    assert tree["backgroundHandoffs"] == tree["cancelledCalls"] == 1
    assert tree["modelToolCalls"] == 1
    assert tree["nestedToolCalls"] == 4
    assert tree["unattributedToolCalls"] == 1
    assert tree["repeatedExecCommands"] == 1
    assert tree["commandsAcrossThreads"] == 1
    assert "private command" not in json.dumps(tree)
    parent, child = tree["threads"]
    assert parent["referenceCostUsd"] == "0.00012"
    assert parent["tokens"]["output"] == 50
    assert parent["sumAgentOnceMs"] == parent["activeAgentOnceMs"] == 2100
    assert parent["parallelAgentOnceMs"] == 0
    assert child["activeAgentOnceMs"] is None
    assert child["role"] == "executor"
    assert child["referenceCostUsd"] is None
    assert child["sumExplicitWaitMs"] is None


def test_atif_attaches_anonymous_tool_and_text_to_its_billed_attempt(archive):
    artifacts = read_and_validate_run_artifacts(archive)
    for event in artifacts.events:
        if event["threadId"] != "thread-root":
            continue
        if event["type"] == "inferenceFinished":
            bill = event["data"]["billing"]
            bill["attempt"] = {"coreAttemptId": "inference-root", "generation": 0}
            bill["inferenceId"] = "sub-attempt:14:inference-root:0"
        if event["type"] == "completion" and event["data"]["atom"]["tool"]:
            header = event["data"]["header"]["event"]
            call = "model-call:14:inference-root:4:test"
            header.update(attemptId=None, callId=call)
            event["data"]["atom"]["tool"]["callId"] = call
    member = next(
        e
        for e in artifacts.events
        if e["type"] == "agentRegistered" and e["threadId"] == "thread-child-1"
    )
    member["data"]["spawnToolCallId"] = call
    trajectory = convert_run_to_atif(artifacts)
    assert len(trajectory.steps) == 1
    step = trajectory.steps[0]
    assert step.message and step.tool_calls and step.llm_call_count == 1
    assert step.extra["nativeInferenceId"] == "sub-attempt:14:inference-root:0"


def test_mixed_error_rate_remains_unknown_when_baseline_has_no_terminal_states(tmp_path):
    trajectory = {
        "steps": [{"source": "agent", "llm_call_count": 2, "tool_calls": [{}]}],
        "final_metrics": {"extra": {"reasoning_output_tokens": 10}},
    }
    (tmp_path / "trajectory.json").write_text(json.dumps(trajectory))
    baseline = extract_baseline_metrics(tmp_path, None)
    assert baseline["tokens"]["reasoning"] == 10
    assert baseline["diagnostics"]["inferences"] == 2
    native = {"diagnostics": {"toolCalls": 1, "toolErrorCalls": 1}}
    metrics = aggregate_diagnostics([baseline, native])
    assert metrics["toolCalls"] == 2
    assert metrics["toolErrorRate"] is None


def test_agent_once_time_counts_concurrent_intervals_once():
    assert _agent_once_timing([(5, 7), (0, 6), (3, 8), (8, 12), (20, 21)]) == {
        "sumAgentOnceMs": 18,
        "activeAgentOnceMs": 13,
        "parallelAgentOnceMs": 4,
    }
    assert _agent_once_timing([(2, 2)])["activeAgentOnceMs"] == 0
    for invalid in [(None, 5), (2, None), (5, 4)]:
        assert all(v is None for v in _agent_once_timing([(0, 3), invalid]).values())


def test_per_thread_cache_and_routing_do_not_merge_children(archive):
    artifacts = read_and_validate_run_artifacts(archive)
    for event in artifacts.events:
        if event["type"] == "inferenceFinished":
            event["data"]["auxiliary"] = False
            child = event["threadId"] != "thread-root"
            event["data"]["billing"].update(
                modelId="other" if child else "primary", effort="high" if child else "low"
            )
    main, child = extract_native_metrics(artifacts)["collaboration"]["threads"]
    assert main["routes"] == [
        {"accountId": "fixture", "modelId": "primary", "effort": "low", "calls": 1}
    ]
    assert child["routes"][0]["modelId"] == "other"
    assert main["peakInputTokens"] == main["tokens"]["input"]
    assert child["promptGenerations"] == 1


def test_parallel_executor_commands_count_distinct_threads_not_local_concurrency():
    local = [("one", 1, 10), ("one", 3, 9)]
    assert _activity_ms(local) == (15, 9, 0)
    assert _activity_ms([*local, ("two", 4, 7), ("three", 6, 12)]) == (24, 11, 6)
    assert _activity_ms([*local, ("two", None, 7)]) == (None, None, None)


def test_executor_overlap_uses_request_times_and_excludes_auxiliary_calls(archive):
    artifacts = read_and_validate_run_artifacts(archive)
    for event in artifacts.events:
        if event["type"] == "agentRegistered":
            event["data"]["role"] = (
                "executor" if event["threadId"] == "thread-root" else "worktree_executor"
            )
        if event["type"] == "inferenceFinished":
            bill = event["data"]["billing"]
            bill["timing"] = {"responseMillis": 3500}
            bill["billingContext"]["startedAt"] = 100 if event["threadId"] == "thread-root" else 102
            if event["threadId"] == "thread-root":
                root = event["data"]

    def metrics():
        return extract_native_metrics(artifacts)["collaboration"]

    assert metrics()["estimatedParallelExecutorResponseMs"] == 0
    assert metrics()["threads"][0]["firstInputTokens"] is None
    root["auxiliary"] = False
    result = metrics()
    assert result["estimatedParallelExecutorResponseMs"] == 1500
    first = result["threads"][0]
    assert first["firstInputTokens"] == root["billing"]["accounting"]["usage"]["inputTokens"]
    assert first["firstCachedInputTokens"] == 0
    del root["billing"]["timing"]
    assert metrics()["estimatedParallelExecutorResponseMs"] is None


def test_validation_metrics_use_terminal_calls_roles_and_review_verdicts(archive):
    artifacts = read_and_validate_run_artifacts(archive)
    root = "thread-root"
    for event in artifacts.events:
        if event["type"] == "agentRegistered" and event["threadId"] == root:
            event["data"]["workspaceId"] = "shared"
    for thread, role in [
        ("worker", "executor"),
        ("review", "reviewer"),
        ("tree", "worktree_executor"),
    ]:
        artifacts.events.append(
            {
                "type": "agentRegistered",
                "threadId": thread,
                "data": {"role": role, "parentThreadId": root, "workspaceId": "shared"},
            }
        )

    def tool(thread, name="exec", state="succeeded", call=None, **fields):
        seq = len(artifacts.events) + 1
        key = call or f"nested:{seq}"
        atom = {
            "tool": {"name": name, "callId": key},
            "startedAt": seq * 10,
            "finishedAt": seq * 10 + 1,
        }
        artifacts.events.append(
            {"eventSeq": seq, "threadId": thread, "type": "completion", "data": {"atom": atom}}
        )
        payload = {"type": "tool", "data": {"state": {"kind": state}}, **fields}
        artifacts.originals[seq] = CompletionOriginal(payload, {})

    tool("worker", command="cargo test", state="denied")
    tool("worker", command="cd tmp && X=1 cargo test -p a", state="failed")
    tool("tree", command="cargo test")
    tool("review", command="cargo build", state="backgroundStarted", call="nested:x")
    tool(
        "review",
        command="cargo build > first.log",
        call="nested:x",
        stderrRef="Blocking waiting for file lock on build directory",
    )
    tool("review", command="cargo build", call="nested:x")
    tool("review", command="cat > verdict <<'EOF'\ncargo build\nEOF\necho 'cargo test'")
    tool(
        "review", "submit_report", state="failed", arguments='{"review":{"disposition":"approved"}}'
    )
    tool("review", "submit_report", arguments='{"review":{"disposition":"needsChanges"}}')
    tool("review", command="cargo build > second.log && cargo test -p b")
    tool(root, command="cargo test -p b")
    tool("review", "submit_report", arguments='{"review":{"disposition":"approved"}}')
    tool(root, command=["go", "test", "./..."])
    tool("review", command="go test ./...")
    # Completion delivery order does not imply execution order.
    artifacts.events[-2]["data"]["atom"]["startedAt"] += 40
    artifacts.events[-2]["data"]["atom"]["finishedAt"] += 40
    tool("tree", command="npm run build && python3 -m pytest")
    tool("worker", command="pnpm run check")
    tool("worker", command="nice -n 15 env OUT=tmp cargo test --offline")
    tool("worker", command=["env", "OUT=tmp", "go", "build", "./..."])
    tool("worker", command="env OUT=tmp cargo check")
    tool("tree", command="cargo check")
    tool("worker", command="echo nice -n 15 env OUT=tmp cargo test")
    result = extract_native_metrics(artifacts)["collaboration"]
    stats = result["validation"]
    assert stats["buildCalls"] == 4
    assert stats["testCalls"] == 8
    assert stats["checkCalls"] == 3
    assert stats["repeatedBuildCalls"] == 1
    assert stats["buildLockWaitCalls"] == 1
    assert stats["sharedExecutorTestCalls"] == 2
    assert stats["sharedExecutorCheckCalls"] == 2
    assert stats["sharedCheckingExecutors"] == 1
    assert stats["rootRepeatedReviewerCalls"] == 2
    assert stats["reviewReports"] == 2
    assert stats["needsChangesReports"] == 1
    assert "second.log" not in json.dumps(result)
