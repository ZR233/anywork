"""从原生 Run Export 与 Harbor 基线产物提取 Token、缓存及 Harness 诊断指标。"""

from __future__ import annotations

import hashlib
import itertools
import json
from collections import Counter, defaultdict
from decimal import Decimal, localcontext
from pathlib import Path

from .artifacts import RunArtifacts, read_json
from .costs import assessment_usd, decimal_text, sum_decimal
from .pricing import PricingTable
from .validation import ValidationMetrics

EXECUTOR_ROLES = frozenset({"executor", "worktree_executor"})
PREFIX_RESET_REASONS = frozenset(
    {
        "initial",
        "promptScopeChanged",
        "accountChanged",
        "modelChanged",
        "baseInstructionsChanged",
        "globalInstructionsChanged",
        "modeRoleChanged",
        "skillCatalogChanged",
        "workspaceInstructionsChanged",
        "requestPropertiesChanged",
        "fixedPrefixChanged",
        "toolSchemaChanged",
        "contextCompacted",
        "contextRecovered",
    }
)


def empty_tokens() -> dict:
    return {
        "input": None,
        "cachedInput": None,
        "cacheWrite": None,
        "output": None,
        "reasoning": None,
        "total": None,
        "cacheHitRate": None,
    }


def empty_diagnostics() -> dict:
    return {
        "inferences": None,
        "toolCalls": None,
        "toolErrorCalls": None,
        "toolErrorRate": None,
        "discoverToolsCalls": None,
        "discoverListCalls": None,
        "discoverDetailsCalls": None,
        "redundantDiscoverCalls": None,
        "discoverOnlyInferences": None,
        "discoverOnlyInferenceRatio": None,
        "discoverCostShare": None,
        "discoverThenRunCodePairs": None,
        "runCodeCalls": None,
        "compactionCount": None,
    }


def _canonical_json(value) -> str:
    if isinstance(value, str):
        stripped = value.strip()
        try:
            parsed = json.loads(stripped)
            return json.dumps(parsed, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        except (ValueError, TypeError):
            return stripped
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


def _tool_result_fingerprint(payload: dict, contents: dict[str, dict]) -> str:
    if contents:
        parts = [
            f"{pointer}:{entry['sha256']}"
            for pointer, entry in sorted(contents.items())
            if entry.get("role") == "toolOutput" or pointer == "/result"
        ]
        if parts:
            return "|".join(parts)
    result = payload.get("result")
    raw = _canonical_json(result).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


def _parse_discover_op(arguments) -> str | None:
    if isinstance(arguments, str):
        try:
            arguments = json.loads(arguments)
        except (ValueError, TypeError):
            return None
    if isinstance(arguments, dict):
        return "details" if arguments.get("full") is True else "list"
    return None


def _ratio(numerator: int | Decimal, denominator: int | Decimal) -> float | None:
    if not denominator:
        return None
    if isinstance(numerator, Decimal) or isinstance(denominator, Decimal):
        with localcontext() as context:
            context.prec = 28
            return float(Decimal(numerator) / Decimal(denominator))
    return numerator / denominator


def _sum_optional_ints(values: list[int | None]) -> int | None:
    if not values or any(v is None for v in values):
        return None
    return sum(values)


def _sum_present_ints(values: list[int | None]) -> int | None:
    present = [v for v in values if v is not None]
    return sum(present) if present else None


def _activity_ms(intervals):
    """Sum elapsed intervals and measure one or more / multiple distinct groups active."""
    changes = []
    for group, start, end in intervals:
        if start is None or end is None or end < start:
            return None, None, None
        changes.extend(((start, group, 1), (end, group, -1)))
    if not changes:
        return None, None, None
    running = Counter()
    total = active = parallel = count = 0
    previous = min(x[0] for x in changes)
    for timestamp, group, delta in sorted(changes, key=lambda x: x[0]):
        elapsed = timestamp - previous
        total += count * elapsed
        if running:
            active += elapsed
        if len(running) >= 2:
            parallel += elapsed
        count += delta
        running[group] += delta
        if not running[group]:
            del running[group]
        previous = timestamp
    return total, active, parallel


def _agent_once_timing(intervals: list[tuple[int | None, int | None]]) -> dict:
    total, active, parallel = _activity_ms((i, a, b) for i, (a, b) in enumerate(intervals))
    return {"sumAgentOnceMs": total, "activeAgentOnceMs": active, "parallelAgentOnceMs": parallel}


def _core_attempt(call_id: str) -> str | None:
    """Decode pl_model_wire::scoped_call_id, whose lengths count UTF-8 bytes."""
    if not call_id.startswith("model-call:"):
        return None
    size, _, body = call_id.removeprefix("model-call:").encode().partition(b":")
    if not size.isdigit() or len(size) > len(str(len(body))):
        return None
    end = int(size)
    if not end or body[end : end + 1] != b":":
        return None
    provider_size, delimiter, provider_id = body[end + 1 :].partition(b":")
    if delimiter and str(len(provider_id)).encode() == provider_size:
        return body[:end].decode()
    return None


def inference_links(events: list[dict]) -> dict[tuple[str, str], str]:
    """Associate History attempts with their final billed generation, independent of flush order."""
    latest = {}
    for event in events:
        if event["type"] != "inferenceFinished":
            continue
        bill = event["data"]["billing"]
        attempt = bill.get("attempt")
        if attempt:
            key = event["threadId"], attempt["coreAttemptId"]
            if key not in latest or latest[key][0] < attempt["generation"]:
                latest[key] = (attempt["generation"], bill["inferenceId"])
    return {key: value for key, (_, value) in latest.items()}


def completion_inference(event: dict, payload: dict, links: dict) -> str | None:
    header = event["data"]["header"]["event"]
    attempt = header.get("attemptId")
    if event["data"]["atom"]["entityKind"] == "inference":
        attempt = payload.get("data", {}).get("inferenceId")
    if not attempt and header.get("callId"):
        attempt = _core_attempt(header["callId"])
    return links.get((event["threadId"], attempt), attempt)


def _priced_usage(usage: dict, model: str | None, pricing: PricingTable | None) -> dict:
    reference = None
    if pricing:
        reference = pricing.estimate_tokens_usd(
            model,
            input_tokens=usage.get("inputTokens"),
            output_tokens=usage.get("outputTokens"),
            cached_input_tokens=usage.get("cacheReadTokens"),
            cache_write_tokens=usage.get("cacheWriteTokens"),
        )
    return {"usage": usage, "referenceUsd": reference}


def _usage_summary(inferences: list[dict]) -> dict:
    def total(field):
        return _sum_optional_ints([inf["usage"].get(field) for inf in inferences])

    input_tokens = total("inputTokens")
    cached = total("cacheReadTokens")
    output = total("outputTokens")
    tokens = total("totalTokens")
    if tokens is None and input_tokens is not None and output is not None:
        tokens = input_tokens + output
    known = [inf["referenceUsd"] for inf in inferences if inf["referenceUsd"] is not None]
    known_cost = decimal_text(sum_decimal(known)) if known else None
    return {
        "tokens": {
            "input": input_tokens,
            "cachedInput": cached,
            "cacheWrite": total("cacheWriteTokens"),
            "output": output,
            "reasoning": total("reasoningTokens"),
            "total": tokens,
            "cacheHitRate": _ratio(cached, input_tokens)
            if input_tokens and cached is not None
            else None,
        },
        "referenceCostUsd": known_cost if len(known) == len(inferences) else None,
        "knownReferenceCostUsd": known_cost,
    }


def _call_totals(counts: Counter) -> dict:
    return {
        key: counts[key]
        for key in (
            "modelToolCalls",
            "nestedToolCalls",
            "unattributedToolCalls",
            "backgroundHandoffs",
            "succeededCalls",
            "failedCalls",
            "deniedCalls",
            "cancelledCalls",
            "interruptedCalls",
            "execCalls",
            "repeatedExecCommands",
            "explicitWaitCalls",
            "agentOnceCalls",
            "lspQueryCalls",
            "lspQuerySucceeded",
        )
    }


def _discovery_metrics(root: list[dict]) -> dict:
    # 根线程（主代理）推理级分析：discover-only 请求比例、费用占比、discover -> run_code 往返
    root_main_infs = [inf for inf in root if not inf["auxiliary"]]
    discover_only_infs = [
        inf
        for inf in root_main_infs
        if inf["tools"] and all(name == "api" for name in inf["tools"])
    ]
    discover_only_count = len(discover_only_infs)
    discover_only_ratio = _ratio(discover_only_count, len(root_main_infs))

    # 费用占比优先使用同笔推理的原生 Standard USD；缺失时回退参考单价估算 USD（口径保持同批一致）
    discover_cost_share: float | None = None
    if root_main_infs:
        for metric in ("standardUsd", "referenceUsd"):
            if all(inf[metric] is not None for inf in root_main_infs):
                total_root_cost = sum_decimal(inf[metric] for inf in root_main_infs)
                disc_cost = sum_decimal(inf[metric] for inf in discover_only_infs)
                discover_cost_share = _ratio(disc_cost, total_root_cost)
                break

    discover_then_run_code = 0
    tool_bearing_root = [inf for inf in root_main_infs if inf["tools"]]
    for previous, current in itertools.pairwise(tool_bearing_root):
        if "api" in previous["tools"] and "run_code" in current["tools"]:
            discover_then_run_code += 1

    return {
        "discoverOnlyInferences": discover_only_count,
        "discoverOnlyInferenceRatio": discover_only_ratio,
        "discoverCostShare": discover_cost_share,
        "discoverThenRunCodePairs": discover_then_run_code,
    }


def extract_native_metrics(
    artifacts: RunArtifacts,
    pricing: PricingTable | None = None,
) -> dict:
    """从已校验的原生 Run Export 提取 Token、参考费用与 Harness 诊断指标。"""
    root_thread_id = None
    call_starts = {}

    prefix_gen: dict[str, int] = defaultdict(int)
    links = inference_links(artifacts.events)
    inferences: dict[tuple[str, str], dict] = {}
    members = {}
    thread_inferences = defaultdict(list)
    compaction_events = 0

    for event in artifacts.events:
        etype = event["type"]
        thread_id = event.get("threadId")
        if etype == "agentRegistered":
            members[thread_id] = event["data"]
            if event["data"]["parentThreadId"] is None:
                root_thread_id = thread_id
        elif etype == "executionLifecycle":
            # Nested tools may lack atom.startedAt but still have a tool_called fact.
            for fact in event["data"]["facts"]:
                tool = fact["head"].get("tool")
                if fact["eventKind"] == "tool_called" and tool:
                    call_starts[thread_id, tool["callId"]] = fact["occurredAt"]
        elif etype == "inferenceFinished" and thread_id:
            data = event["data"]
            bill = data["billing"]
            inference_id = bill["inferenceId"]
            reason = bill.get("prefixChangedReason")
            if reason in PREFIX_RESET_REASONS:
                prefix_gen[thread_id] += 1
            if reason == "contextCompacted":
                compaction_events += 1
            usage = (bill.get("accounting") or {}).get("usage") or {}
            costs = (bill.get("accounting") or {}).get("costs") or {}
            std_usd = assessment_usd(costs.get("standard"))
            # RunArtifacts already rejects duplicate bills within one thread.
            inference = {
                "generation": bill.get("promptGeneration") or prefix_gen[thread_id],
                "auxiliary": data["auxiliary"],
                "route": (bill.get("accountId"), bill.get("modelId"), bill.get("effort")),
                "startedAt": (bill.get("billingContext") or {}).get("startedAt"),
                **_priced_usage(usage, bill.get("modelId"), pricing),
                "standardUsd": std_usd,
                "responseMs": (bill.get("timing") or {}).get("responseMillis"),
                "tools": [],
            }
            inferences[thread_id, inference_id] = inference
            thread_inferences[thread_id].append(inference)

    # 扫描 tool completion，按 (threadId, attemptId) 归属到对应推理并核对同前缀代次重复 api
    seen_discover: set[tuple[str, int, str, str]] = set()
    calls = set()
    handoffs = set()
    counts = defaultdict(Counter)
    commands = defaultdict(set)
    wait_times = defaultdict(list)
    once_times = defaultdict(list)
    exec_times = defaultdict(list)
    executor_commands = []
    validation = ValidationMetrics()
    discover_calls = 0
    discover_list_calls = 0
    discover_details_calls = 0
    redundant_discover_calls = 0
    run_code_calls = 0

    for event in artifacts.events:
        if event["type"] != "completion":
            continue
        seq = event["eventSeq"]
        original = artifacts.originals.get(seq)
        if original is None:
            continue
        payload = original.payload
        if payload.get("type") != "tool":
            continue
        thread_id = event["threadId"]
        atom = event["data"]["atom"]
        tool = atom.get("tool")
        if not tool:
            continue
        call_id, tool_name = tool["callId"], tool["name"]
        key = thread_id, call_id
        thread_counts = counts[thread_id]
        state = (payload.get("data", {}).get("state") or {}).get("kind")
        if state == "backgroundStarted":
            if key not in handoffs:
                handoffs.add(key)
                thread_counts["backgroundHandoffs"] += 1
            continue
        if key in calls or state not in {
            "succeeded",
            "failed",
            "cancelled",
            "denied",
            "interrupted",
        }:
            continue
        calls.add(key)
        member = members.get(thread_id, {})
        validation.observe(
            artifacts, original, tool_name,
            "root" if thread_id == root_thread_id else member.get("role"),
            thread_id, member.get("workspaceId"), call_starts.get(key, atom.get("startedAt")),
            atom.get("finishedAt"), state,
        )
        thread_counts[state + "Calls"] += 1
        if atom.get("wait") or tool_name == "agent_once":
            once = tool_name == "agent_once"
            thread_counts["agentOnceCalls" if once else "explicitWaitCalls"] += 1
            start = call_starts.get(key, atom.get("startedAt"))
            finish = atom.get("finishedAt")
            if once:
                once_times[thread_id].append((start, finish))
            else:
                wait_times[thread_id].append(
                    finish - start
                    if start is not None and finish is not None and finish >= start
                    else None
                )
        if tool_name == "lsp_query":
            thread_counts["lspQueryCalls"] += 1
            thread_counts["lspQuerySucceeded"] += int(state == "succeeded")
        if tool_name == "exec":
            if members.get(thread_id, {}).get("role") in EXECUTOR_ROLES:
                executor_commands.append(
                    (thread_id, call_starts.get(key, atom.get("startedAt")), atom.get("finishedAt"))
                )
            thread_counts["execCalls"] += 1
            exec_times[thread_id].append(payload.get("durationMs"))
            command = payload.get("command")
            if isinstance(command, str) and command:
                # Count identical command text only; never expose command content or assume
                # the files it reads are unchanged.
                digest = hashlib.sha256(command.encode()).digest()
                if digest in commands[thread_id]:
                    thread_counts["repeatedExecCommands"] += 1
                commands[thread_id].add(digest)
        inf = None
        if call_id.startswith("nested:"):
            thread_counts["nestedToolCalls"] += 1
        else:
            inference_id = completion_inference(event, payload, links)
            inf = inferences.get((thread_id, inference_id))
            if inf is not None:
                thread_counts["modelToolCalls"] += 1
                inf["tools"].append(tool_name)
            else:
                thread_counts["unattributedToolCalls"] += 1

        if tool_name == "api":
            discover_calls += 1
            op = _parse_discover_op(payload.get("arguments"))
            if op == "list":
                discover_list_calls += 1
            elif op == "details":
                discover_details_calls += 1
            if inf is None or state != "succeeded":
                continue
            generation = inf["generation"]
            fingerprint = (
                thread_id,
                generation,
                _canonical_json(payload.get("arguments")),
                _tool_result_fingerprint(payload, original.contents),
            )
            if fingerprint in seen_discover:
                redundant_discover_calls += 1
            else:
                seen_discover.add(fingerprint)
        elif tool_name == "run_code":
            run_code_calls += 1

    all_infs = list(inferences.values())
    totals = Counter()
    threads = []
    exec_frequencies = Counter()
    executor_responses = []
    for thread, member in members.items():
        totals.update(counts[thread])
        exec_frequencies.update(commands[thread])
        records = thread_inferences[thread]
        turns = [r for r in records if not r["auxiliary"]]
        routes = Counter(r["route"] for r in turns)
        first = {}
        if turns and all(r["startedAt"] is not None for r in turns):
            first = min(turns, key=lambda r: r["startedAt"])["usage"]
        if member.get("role") in EXECUTOR_ROLES:
            # Native billing freezes request start in Unix seconds. Export may flush
            # many threads at once, so emittedAt cannot measure request overlap.
            for r in turns:
                start, duration = r["startedAt"], r["responseMs"]
                if start is None or duration is None:
                    executor_responses.append((thread, None, None))
                else:
                    executor_responses.append((thread, start * 1000, start * 1000 + duration))
        inputs = [r["usage"].get("inputTokens") for r in records]
        threads.append(
            {
                "threadId": thread,
                "role": member.get("role"),
                "parentThreadId": member.get("parentThreadId"),
                "inferences": len(records),
                "routes": [
                    {"accountId": account, "modelId": model, "effort": effort, "calls": n}
                    for (account, model, effort), n in routes.items()
                ],
                "firstInputTokens": first.get("inputTokens"),
                "firstCachedInputTokens": first.get("cacheReadTokens"),
                "peakInputTokens": max(inputs) if inputs and None not in inputs else None,
                "promptGenerations": len({r["generation"] for r in records}) or None,
                **_usage_summary(records),
                **_call_totals(counts[thread]),
                # Summed durations can overlap. Never infer parent wait from a silent interval.
                "sumExplicitWaitMs": _sum_optional_ints(wait_times[thread]),
                **_agent_once_timing(once_times[thread]),
                "sumExecMs": _sum_optional_ints(exec_times[thread]),
                "sumModelResponseMs": _sum_optional_ints([r["responseMs"] for r in records]),
            }
        )
    tool_calls = len(calls)
    tool_error_calls = totals["failedCalls"]
    return {
        **_usage_summary(all_infs),
        "collaboration": {
            **_call_totals(totals),
            "parallelExecutorExecMs": _activity_ms(executor_commands)[2],
            "estimatedParallelExecutorResponseMs": _activity_ms(executor_responses)[2],
            "commandsAcrossThreads": sum(n > 1 for n in exec_frequencies.values()),
            "validation": validation.summary(),
            "threads": threads,
        },
        "diagnostics": {
            "inferences": len(all_infs),
            "toolCalls": tool_calls,
            "toolErrorCalls": tool_error_calls,
            "toolErrorRate": _ratio(tool_error_calls, tool_calls),
            "discoverToolsCalls": discover_calls,
            "discoverListCalls": discover_list_calls,
            "discoverDetailsCalls": discover_details_calls,
            "redundantDiscoverCalls": redundant_discover_calls,
            **_discovery_metrics(thread_inferences[root_thread_id]),
            "runCodeCalls": run_code_calls,
            "compactionCount": compaction_events,
        },
    }


def extract_baseline_metrics(
    agent_dir: Path,
    context,
    default_model: str | None = None,
    pricing: PricingTable | None = None,
) -> dict:
    """从 Harbor 基线（如 Codex）的 AgentContext 与 ATIF trajectory.json 提取对齐指标。"""
    diagnostics = empty_diagnostics()
    charges = []
    if context is not None:
        usage_by_model = context.model_usage or {default_model: context}
        for model_name, counters in usage_by_model.items():
            usage = {
                "inputTokens": getattr(counters, "n_input_tokens", None),
                "cacheReadTokens": getattr(counters, "n_cache_tokens", None),
                "outputTokens": getattr(counters, "n_output_tokens", None),
            }
            charges.append(_priced_usage(usage, model_name or default_model, pricing))
    metrics = _usage_summary(charges)
    trajectory_path = agent_dir / "trajectory.json"
    if trajectory_path.is_file():
        try:
            trajectory = read_json(trajectory_path)
            steps = trajectory.get("steps") or []
            agent_steps = [s for s in steps if isinstance(s, dict) and s.get("source") == "agent"]
            tool_count = sum(len(s.get("tool_calls") or []) for s in agent_steps)
            diagnostics["inferences"] = sum(step.get("llm_call_count", 1) for step in agent_steps)
            diagnostics["toolCalls"] = tool_count
            extra = (trajectory.get("final_metrics") or {}).get("extra") or {}
            reasoning = extra.get("reasoning_output_tokens")
            if type(reasoning) is int and reasoning >= 0:
                metrics["tokens"]["reasoning"] = reasoning
        except (OSError, ValueError, TypeError):
            pass

    return {**metrics, "diagnostics": diagnostics}


def aggregate_tokens(records: list[dict]) -> dict:
    if not records:
        return empty_tokens()
    token_list = [r.get("tokens") or empty_tokens() for r in records]
    total_in = _sum_optional_ints([t.get("input") for t in token_list])
    total_cached = _sum_optional_ints([t.get("cachedInput") for t in token_list])
    total_cache_write = _sum_optional_ints([t.get("cacheWrite") for t in token_list])
    total_out = _sum_optional_ints([t.get("output") for t in token_list])
    total_reasoning = _sum_optional_ints([t.get("reasoning") for t in token_list])
    total_all = _sum_optional_ints([t.get("total") for t in token_list])
    return {
        "input": total_in,
        "cachedInput": total_cached,
        "cacheWrite": total_cache_write,
        "output": total_out,
        "reasoning": total_reasoning,
        "total": total_all,
        "cacheHitRate": (
            _ratio(total_cached, total_in)
            if total_cached is not None and total_in is not None and total_in > 0
            else None
        ),
    }


def aggregate_diagnostics(records: list[dict]) -> dict:
    if not records:
        return empty_diagnostics()
    items = [r.get("diagnostics") or empty_diagnostics() for r in records]
    inferences = _sum_present_ints([d.get("inferences") for d in items])
    tool_calls = _sum_present_ints([d.get("toolCalls") for d in items])
    # Baseline trajectories without terminal status cannot contribute zero errors.
    tool_errors = _sum_optional_ints([d.get("toolErrorCalls") for d in items])
    discover_calls = _sum_present_ints([d.get("discoverToolsCalls") for d in items])
    discover_list = _sum_present_ints([d.get("discoverListCalls") for d in items])
    discover_details = _sum_present_ints([d.get("discoverDetailsCalls") for d in items])
    redundant = _sum_present_ints([d.get("redundantDiscoverCalls") for d in items])
    discover_only = _sum_present_ints([d.get("discoverOnlyInferences") for d in items])
    discover_pairs = _sum_present_ints([d.get("discoverThenRunCodePairs") for d in items])
    run_code = _sum_present_ints([d.get("runCodeCalls") for d in items])
    compactions = _sum_present_ints([d.get("compactionCount") for d in items])

    cost_shares = [d["discoverCostShare"] for d in items if d.get("discoverCostShare") is not None]
    ratio_values = [
        d["discoverOnlyInferenceRatio"]
        for d in items
        if d.get("discoverOnlyInferenceRatio") is not None
    ]
    return {
        "inferences": inferences,
        "toolCalls": tool_calls,
        "toolErrorCalls": tool_errors,
        "toolErrorRate": (
            _ratio(tool_errors, tool_calls)
            if tool_errors is not None and tool_calls is not None and tool_calls > 0
            else None
        ),
        "discoverToolsCalls": discover_calls,
        "discoverListCalls": discover_list,
        "discoverDetailsCalls": discover_details,
        "redundantDiscoverCalls": redundant,
        "discoverOnlyInferences": discover_only,
        "discoverOnlyInferenceRatio": (
            sum(ratio_values) / len(ratio_values) if ratio_values else None
        ),
        "discoverCostShare": (sum(cost_shares) / len(cost_shares) if cost_shares else None),
        "discoverThenRunCodePairs": discover_pairs,
        "runCodeCalls": run_code,
        "compactionCount": compactions,
    }
