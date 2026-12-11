"""从 Run Export v4 与 Harbor 基线产物提取 Token、缓存及 Harness 诊断指标。"""

from __future__ import annotations

import hashlib
import itertools
import json
from collections import defaultdict
from decimal import Decimal, localcontext
from pathlib import Path

from .artifacts import RunArtifacts, read_json
from .costs import assessment_usd, decimal_text, sum_decimal
from .pricing import PricingTable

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
        op = arguments.get("op")
        if op in ("list", "details"):
            return op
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


def extract_native_metrics(
    artifacts: RunArtifacts,
    pricing: PricingTable | None = None,
) -> dict:
    """从已校验的 Run Export v4 提取 Token、参考费用与 Harness 诊断指标。"""
    root_thread_id = (artifacts.result or {}).get("rootThreadId")
    if root_thread_id is None:
        for event in artifacts.events:
            if event["type"] == "agentRegistered" and event["data"].get("parentThreadId") is None:
                root_thread_id = event["data"]["threadId"]
                break

    prefix_gen: dict[str, int] = defaultdict(int)
    inferences: dict[tuple[str, str], dict] = {}
    root_inference_order: list[tuple[str, str]] = []
    compaction_events = 0

    for event in artifacts.events:
        etype = event["type"]
        thread_id = event.get("threadId")
        if etype == "inferenceFinished" and thread_id:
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
            ref_usd = (
                pricing.estimate_tokens_usd(
                    bill.get("modelId"),
                    input_tokens=usage.get("inputTokens"),
                    output_tokens=usage.get("outputTokens"),
                    cached_input_tokens=usage.get("cacheReadTokens"),
                    cache_write_tokens=usage.get("cacheWriteTokens"),
                )
                if pricing
                else None
            )
            key = (thread_id, inference_id)
            if key not in inferences:
                inferences[key] = {
                    "threadId": thread_id,
                    "inferenceId": inference_id,
                    "generation": prefix_gen[thread_id],
                    "auxiliary": bool(data.get("auxiliary")),
                    "purpose": bill.get("purpose"),
                    "modelId": bill.get("modelId"),
                    "usage": usage,
                    "standardUsd": std_usd,
                    "referenceUsd": ref_usd,
                    "tools": [],
                }
                if thread_id == root_thread_id:
                    root_inference_order.append(key)
        elif etype == "executionLifecycle":
            kind = (event.get("data") or {}).get("kind")
            if kind == "compaction":
                compaction_events += 1

    # 扫描 tool completion，按 (threadId, attemptId) 归属到对应推理并核对同前缀代次重复 discover_tools
    seen_discover: set[tuple[str, int, str, str]] = set()
    tool_calls = 0
    tool_error_calls = 0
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
        thread_id = event.get("threadId") or ""
        attempt_id = (event.get("source") or {}).get("attemptId") or (
            event["data"]["header"]["event"].get("attemptId")
        )
        invocation = (payload.get("data") or {}).get("invocation") or {}
        tool_name = (
            invocation.get("name")
            or event["data"]["header"]["event"].get("toolName")
            or ""
        )
        state = (payload.get("data") or {}).get("state") or {}
        state_kind = state.get("kind")
        tool_calls += 1
        if state_kind is not None and state_kind != "succeeded":
            tool_error_calls += 1

        inf = inferences.get((thread_id, attempt_id)) if attempt_id else None
        if inf is not None:
            inf["tools"].append(tool_name)

        if tool_name == "discover_tools":
            discover_calls += 1
            op = _parse_discover_op(payload.get("arguments"))
            if op == "list":
                discover_list_calls += 1
            elif op == "details":
                discover_details_calls += 1
            generation = inf["generation"] if inf is not None else prefix_gen[thread_id]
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

    # 根线程（主代理）推理级分析：discover-only 请求比例、费用占比、discover -> run_code 往返
    root_main_infs = [
        inferences[key] for key in root_inference_order if not inferences[key]["auxiliary"]
    ]
    discover_only_infs = [
        inf
        for inf in root_main_infs
        if inf["tools"] and all(name == "discover_tools" for name in inf["tools"])
    ]
    discover_only_count = len(discover_only_infs)
    discover_only_ratio = _ratio(discover_only_count, len(root_main_infs))

    # 费用占比优先使用同笔推理的原生 Standard USD；缺失时回退参考单价估算 USD（口径保持同批一致）
    discover_cost_share: float | None = None
    if root_main_infs:
        if all(inf["standardUsd"] is not None for inf in root_main_infs):
            total_root_cost = sum_decimal(inf["standardUsd"] for inf in root_main_infs)
            disc_cost = sum_decimal(inf["standardUsd"] for inf in discover_only_infs)
            discover_cost_share = _ratio(disc_cost, total_root_cost)
        elif all(inf["referenceUsd"] is not None for inf in root_main_infs):
            total_root_cost = sum_decimal(inf["referenceUsd"] for inf in root_main_infs)
            disc_cost = sum_decimal(inf["referenceUsd"] for inf in discover_only_infs)
            discover_cost_share = _ratio(disc_cost, total_root_cost)

    discover_then_run_code = 0
    tool_bearing_root = [inf for inf in root_main_infs if inf["tools"]]
    for previous, current in itertools.pairwise(tool_bearing_root):
        if "discover_tools" in previous["tools"] and "run_code" in current["tools"]:
            discover_then_run_code += 1

    # Token 与参考费用汇总（全树去重：inferences 字典本身已按 (threadId, inferenceId) 去重）
    all_infs = list(inferences.values())
    input_tokens = _sum_optional_ints([inf["usage"].get("inputTokens") for inf in all_infs])
    cached_tokens = _sum_optional_ints([inf["usage"].get("cacheReadTokens") for inf in all_infs])
    cache_write_tokens = _sum_optional_ints(
        [inf["usage"].get("cacheWriteTokens") for inf in all_infs]
    )
    output_tokens = _sum_optional_ints([inf["usage"].get("outputTokens") for inf in all_infs])
    reasoning_tokens = _sum_optional_ints([inf["usage"].get("reasoningTokens") for inf in all_infs])
    total_tokens = _sum_optional_ints([inf["usage"].get("totalTokens") for inf in all_infs])
    if total_tokens is None and input_tokens is not None and output_tokens is not None:
        total_tokens = input_tokens + output_tokens

    cache_hit_rate = (
        _ratio(cached_tokens, input_tokens)
        if cached_tokens is not None and input_tokens is not None and input_tokens > 0
        else None
    )

    ref_values = [inf["referenceUsd"] for inf in all_infs]
    known_ref = [v for v in ref_values if v is not None]
    reference_usd = (
        decimal_text(sum_decimal(known_ref))
        if all_infs and len(known_ref) == len(all_infs)
        else None
    )
    known_reference_usd = decimal_text(sum_decimal(known_ref)) if known_ref else None

    return {
        "tokens": {
            "input": input_tokens,
            "cachedInput": cached_tokens,
            "cacheWrite": cache_write_tokens,
            "output": output_tokens,
            "reasoning": reasoning_tokens,
            "total": total_tokens,
            "cacheHitRate": cache_hit_rate,
        },
        "referenceCostUsd": reference_usd,
        "knownReferenceCostUsd": known_reference_usd,
        "diagnostics": {
            "inferences": len(all_infs),
            "toolCalls": tool_calls,
            "toolErrorCalls": tool_error_calls,
            "toolErrorRate": _ratio(tool_error_calls, tool_calls),
            "discoverToolsCalls": discover_calls,
            "discoverListCalls": discover_list_calls,
            "discoverDetailsCalls": discover_details_calls,
            "redundantDiscoverCalls": redundant_discover_calls,
            "discoverOnlyInferences": discover_only_count,
            "discoverOnlyInferenceRatio": discover_only_ratio,
            "discoverCostShare": discover_cost_share,
            "discoverThenRunCodePairs": discover_then_run_code,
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
    tokens = empty_tokens()
    diagnostics = empty_diagnostics()
    ref_usd: str | None = None
    known_ref_usd: str | None = None

    if context is not None:
        model_usage = context.model_usage or {}
        if model_usage:
            inputs: list[int | None] = []
            cached: list[int | None] = []
            outputs: list[int | None] = []
            ref_parts: list[str | None] = []
            for model_name, usage in model_usage.items():
                in_tok = getattr(usage, "n_input_tokens", None)
                ca_tok = getattr(usage, "n_cache_tokens", None)
                out_tok = getattr(usage, "n_output_tokens", None)
                inputs.append(in_tok)
                cached.append(ca_tok)
                outputs.append(out_tok)
                ref_parts.append(
                    pricing.estimate_tokens_usd(
                        model_name or default_model,
                        input_tokens=in_tok,
                        output_tokens=out_tok,
                        cached_input_tokens=ca_tok,
                    )
                    if pricing
                    else None
                )
            total_in = _sum_optional_ints(inputs)
            total_cached = _sum_optional_ints(cached)
            total_out = _sum_optional_ints(outputs)
            tokens.update(
                input=total_in,
                cachedInput=total_cached,
                output=total_out,
                total=(total_in + total_out) if (total_in is not None and total_out is not None) else None,
                cacheHitRate=(
                    _ratio(total_cached, total_in)
                    if total_cached is not None and total_in is not None and total_in > 0
                    else None
                ),
            )
            known = [v for v in ref_parts if v is not None]
            known_ref_usd = decimal_text(sum_decimal(known)) if known else None
            if ref_parts and len(known) == len(ref_parts):
                ref_usd = known_ref_usd
        else:
            in_tok = getattr(context, "n_input_tokens", None)
            ca_tok = getattr(context, "n_cache_tokens", None)
            out_tok = getattr(context, "n_output_tokens", None)
            if in_tok is not None or out_tok is not None:
                tokens.update(
                    input=in_tok,
                    cachedInput=ca_tok,
                    output=out_tok,
                    total=(in_tok + out_tok) if (in_tok is not None and out_tok is not None) else None,
                    cacheHitRate=(
                        _ratio(ca_tok, in_tok)
                        if ca_tok is not None and in_tok is not None and in_tok > 0
                        else None
                    ),
                )
                est = (
                    pricing.estimate_tokens_usd(
                        default_model,
                        input_tokens=in_tok,
                        output_tokens=out_tok,
                        cached_input_tokens=ca_tok,
                    )
                    if pricing
                    else None
                )
                ref_usd = est
                known_ref_usd = est

    trajectory_path = agent_dir / "trajectory.json"
    if trajectory_path.is_file():
        try:
            trajectory = read_json(trajectory_path)
            steps = trajectory.get("steps") or []
            agent_steps = [s for s in steps if isinstance(s, dict) and s.get("source") == "agent"]
            tool_count = sum(len(s.get("tool_calls") or []) for s in agent_steps)
            diagnostics["inferences"] = len(agent_steps)
            diagnostics["toolCalls"] = tool_count
        except (OSError, ValueError, TypeError):
            pass

    return {
        "tokens": tokens,
        "referenceCostUsd": ref_usd,
        "knownReferenceCostUsd": known_ref_usd,
        "diagnostics": diagnostics,
    }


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
    tool_errors = _sum_present_ints([d.get("toolErrorCalls") for d in items])
    discover_calls = _sum_present_ints([d.get("discoverToolsCalls") for d in items])
    discover_list = _sum_present_ints([d.get("discoverListCalls") for d in items])
    discover_details = _sum_present_ints([d.get("discoverDetailsCalls") for d in items])
    redundant = _sum_present_ints([d.get("redundantDiscoverCalls") for d in items])
    discover_only = _sum_present_ints([d.get("discoverOnlyInferences") for d in items])
    discover_pairs = _sum_present_ints([d.get("discoverThenRunCodePairs") for d in items])
    run_code = _sum_present_ints([d.get("runCodeCalls") for d in items])
    compactions = _sum_present_ints([d.get("compactionCount") for d in items])

    cost_shares = [
        d["discoverCostShare"] for d in items if d.get("discoverCostShare") is not None
    ]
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
