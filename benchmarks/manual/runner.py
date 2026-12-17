#!/usr/bin/env python3
"""Manual real-model benchmark runner for Anywork (ACP & Native).

Runs isolated cold-start trials using production `anywk exec-acp` or `anywk exec`,
collects delegation/model/usage telemetry from the isolated studio SQLite databases,
executes hidden oracle tests on a separate verification copy, and produces
structured JSON + Markdown reports under `target/manual-bench/`.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
CASES_DIR = Path(__file__).resolve().parent / "cases"
DEFAULT_OUTPUT_ROOT = REPO_ROOT / "target" / "manual-bench"


def discover_cases() -> dict[str, Path]:
    cases: dict[str, Path] = {}
    if not CASES_DIR.is_dir():
        return cases
    for entry in sorted(CASES_DIR.iterdir()):
        if entry.is_dir() and (entry / "case.json").is_file():
            cases[entry.name] = entry
    return cases


def load_case(case_id: str) -> tuple[Path, dict[str, Any]]:
    cases = discover_cases()
    if case_id not in cases:
        available = ", ".join(sorted(cases)) or "(none)"
        raise SystemExit(f"Unknown case {case_id!r}. Available: {available}")
    case_dir = cases[case_id]
    meta = json.loads((case_dir / "case.json").read_text(encoding="utf-8"))
    return case_dir, meta


def default_bin_dir() -> Path:
    for profile in ("debug", "release"):
        candidate = REPO_ROOT / "target" / profile
        if (candidate / "anywk").is_file():
            return candidate
    return REPO_ROOT / "target" / "debug"


def resolve_binaries(bin_dir: Path | None) -> tuple[Path, Path]:
    base = bin_dir.resolve() if bin_dir else default_bin_dir()
    anywk = base / "anywk"
    mcp = base / "pl-studio-mcp"
    if not anywk.is_file():
        raise SystemExit(
            f"Missing anywk binary at {anywk}. Build first:\n"
            "  cargo build --locked -p pl-studio-cli -p pl-studio-mcp --bin anywk --bin pl-studio-mcp"
        )
    return anywk, mcp


def set_toml_delegation(config_text: str, mode: str, preference: str) -> str:
    """Update [delegation] mode & preference in an isolated config.toml copy."""
    lines = config_text.splitlines()
    out: list[str] = []
    in_delegation = False
    found_section = False
    wrote_mode = False
    wrote_pref = False

    def flush_missing() -> None:
        nonlocal wrote_mode, wrote_pref
        if not wrote_mode:
            out.append(f'mode = "{mode}"')
            wrote_mode = True
        if not wrote_pref:
            out.append(f'preference = "{preference}"')
            wrote_pref = True

    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and not stripped.startswith("[["):
            if in_delegation:
                flush_missing()
                in_delegation = False
            if stripped == "[delegation]":
                in_delegation = True
                found_section = True
            out.append(line)
            continue
        if in_delegation:
            if re.match(r"^mode\s*=", stripped):
                out.append(f'mode = "{mode}"')
                wrote_mode = True
                continue
            if re.match(r"^preference\s*=", stripped):
                out.append(f'preference = "{preference}"')
                wrote_pref = True
                continue
        out.append(line)

    if in_delegation:
        flush_missing()
    elif not found_section:
        if out and out[-1].strip():
            out.append("")
        out.append("[delegation]")
        out.append(f'mode = "{mode}"')
        out.append(f'preference = "{preference}"')

    return "\n".join(out) + "\n"


def prepare_isolated_studio_home(
    source_home: Path,
    dest_home: Path,
    delegation_mode: str,
    delegation_preference: str,
) -> None:
    """Copy only non-secret configuration files into an isolated studio home."""
    config_src = source_home / "config.toml"
    if not config_src.is_file():
        raise SystemExit(f"Source studio home missing config.toml: {config_src}")

    dest_home.mkdir(parents=True, exist_ok=True)
    raw_config = config_src.read_text(encoding="utf-8")
    updated = set_toml_delegation(raw_config, delegation_mode, delegation_preference)
    (dest_home / "config.toml").write_text(updated, encoding="utf-8")

    # Copy non-database configuration subdirs (ACP definitions, custom profiles/modes).
    # Do NOT pre-create `data/` before Studio initializes its authoritative layout marker.
    for rel in ("acp", "agents", "modes"):
        src_dir = source_home / rel
        if src_dir.is_dir():
            dst_dir = dest_home / rel
            dst_dir.parent.mkdir(parents=True, exist_ok=True)
            shutil.copytree(src_dir, dst_dir, dirs_exist_ok=True)


def bootstrap_layout_and_catalogs(
    anywk: Path,
    source_home: Path,
    studio_home: Path,
    backend: str,
    account: str,
    env: dict[str, str],
) -> None:
    """Let Studio create a valid fresh data/ layout, then copy cached model catalogs."""
    catalogs_src = source_home / "data" / "model-catalogs"
    if backend == "acp":
        probe = subprocess.run(
            [
                str(anywk),
                "acp-options",
                "--studio-home",
                str(studio_home),
                "--account",
                account,
            ],
            cwd=REPO_ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        if probe.returncode != 0:
            raise SystemExit(
                f"ACP preflight probe failed (exit={probe.returncode}):\n{probe.stderr[-1500:]}"
            )
        if catalogs_src.is_dir() and (studio_home / "data").is_dir():
            shutil.copytree(
                catalogs_src,
                studio_home / "data" / "model-catalogs",
                dirs_exist_ok=True,
            )


def init_seed_workspace(seed_dir: Path, work_dir: Path) -> None:
    shutil.copytree(seed_dir, work_dir)
    # Remove any accidental target dir from seed
    seed_target = work_dir / "target"
    if seed_target.exists():
        shutil.rmtree(seed_target)
    subprocess.run(["git", "init", "-q"], cwd=work_dir, check=True)
    subprocess.run(["git", "add", "--all"], cwd=work_dir, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=Manual Bench",
            "-c",
            "user.email=bench@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "bench seed",
        ],
        cwd=work_dir,
        check=True,
    )


def apply_instructions_override(
    anywk: Path,
    studio_home: Path,
    instructions_dir: Path,
    skills_dir: Path | None,
    env: dict[str, str],
) -> None:
    """Publish built-in resources once, then overlay candidate instructions/skills."""
    # Trigger builtin resource publication without running a task by probing acp-options
    # or pre-seeding builtin dir directly from repo assets.
    builtin_root = studio_home / "studio" / "builtin"
    repo_assets = REPO_ROOT / "code" / "pl-studio-runtime" / "assets"
    builtin_instructions = builtin_root / "instructions"
    builtin_skills = builtin_root / "skills"
    builtin_root.mkdir(parents=True, exist_ok=True)

    # Copy full baseline builtin skills & instructions from repo assets first
    if (repo_assets / "skills").is_dir():
        shutil.copytree(repo_assets / "skills", builtin_skills, dirs_exist_ok=True)
    if (repo_assets / "instructions").is_dir():
        shutil.copytree(repo_assets / "instructions", builtin_instructions, dirs_exist_ok=True)

    # Overlay custom instructions_dir
    if builtin_instructions.exists():
        shutil.rmtree(builtin_instructions)
    shutil.copytree(instructions_dir, builtin_instructions)

    if skills_dir is not None:
        if builtin_skills.exists():
            shutil.rmtree(builtin_skills)
        shutil.copytree(skills_dir, builtin_skills)


def run_oracle_check(work_dir: Path, oracle_dir: Path, oracle_cmd: list[str], verify_dir: Path) -> dict[str, Any]:
    if verify_dir.exists():
        shutil.rmtree(verify_dir)
    shutil.copytree(
        work_dir,
        verify_dir,
        ignore=shutil.ignore_patterns(".git", "target"),
    )
    # Overlay hidden oracle files into verification copy
    for src in oracle_dir.rglob("*"):
        rel = src.relative_to(oracle_dir)
        dst = verify_dir / rel
        if src.is_dir():
            dst.mkdir(parents=True, exist_ok=True)
        else:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)

    started = time.monotonic()
    proc = subprocess.run(
        oracle_cmd,
        cwd=verify_dir,
        capture_output=True,
        text=True,
        timeout=300,
    )
    elapsed = round(time.monotonic() - started, 3)
    return {
        "command": oracle_cmd,
        "exitCode": proc.returncode,
        "passed": proc.returncode == 0,
        "elapsedSec": elapsed,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
    }


def _find_db(studio_home: Path, filename: str) -> Path | None:
    for candidate in (
        studio_home / "data" / filename,
        studio_home / "studio" / filename,
        studio_home / filename,
    ):
        if candidate.is_file():
            return candidate
    for found in studio_home.rglob(filename):
        if found.is_file():
            return found
    return None


def _parse_json_safe(raw: str | None) -> Any:
    if not raw:
        return None
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        return None


def _parse_catalog_toml(catalog_path: Path) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Minimal zero-dependency parser for Studio's data/catalog.toml [[agents]] and [[sessions]]."""
    agents: list[dict[str, Any]] = []
    sessions: list[dict[str, Any]] = []
    current_list: str | None = None
    current_obj: dict[str, Any] | None = None
    subpath: list[str] = []

    def parse_val(raw: str) -> Any:
        raw = raw.strip()
        if raw.startswith('"') and raw.endswith('"'):
            try:
                return json.loads(raw)
            except json.JSONDecodeError:
                return raw[1:-1]
        if raw == "true":
            return True
        if raw == "false":
            return False
        if re.fullmatch(r"-?\d+", raw):
            return int(raw)
        return raw

    for line in catalog_path.read_text(encoding="utf-8", errors="replace").splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        if s == "[[agents]]":
            current_list = "agents"
            current_obj = {}
            subpath = []
            agents.append(current_obj)
            continue
        if s == "[[sessions]]":
            current_list = "sessions"
            current_obj = {}
            subpath = []
            sessions.append(current_obj)
            continue
        if s.startswith("[") and s.endswith("]") and not s.startswith("[["):
            header = s[1:-1].strip()
            parts = [p.strip() for p in header.split(".")]
            if current_list and parts and parts[0] == current_list:
                subpath = parts[1:]
            else:
                subpath = []
            continue
        if current_obj is None or "=" not in s:
            continue
        k, v = s.split("=", 1)
        k = k.strip()
        val = parse_val(v)
        target = current_obj
        for seg in subpath:
            nxt = target.setdefault(seg, {})
            if isinstance(nxt, dict):
                target = nxt
        target[k] = val

    return agents, sessions


def collect_studio_telemetry(studio_home: Path) -> dict[str, Any]:
    """Read isolated data/catalog.toml, studio.sqlite & calls/calls.sqlite without touching user data."""
    catalog_path = studio_home / "data" / "catalog.toml"
    studio_db = _find_db(studio_home, "studio.sqlite")
    calls_db = _find_db(studio_home, "calls.sqlite")

    catalog_agents: list[dict[str, Any]] = []
    catalog_sessions: list[dict[str, Any]] = []
    if catalog_path.is_file():
        catalog_agents, catalog_sessions = _parse_catalog_toml(catalog_path)

    evaluations: list[dict[str, Any]] = []
    if studio_db is not None:
        conn = sqlite3.connect(f"file:{studio_db}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        try:
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type='table'"
                ).fetchall()
            }
            if "agent_evaluations" in tables:
                eval_cols = [
                    r[1]
                    for r in conn.execute("PRAGMA table_info(agent_evaluations)").fetchall()
                ]
                for row in conn.execute("SELECT * FROM agent_evaluations").fetchall():
                    evaluations.append({col: row[col] for col in eval_cols})
        finally:
            conn.close()

    ledger_by_agent: dict[str, list[dict[str, Any]]] = {}
    stats_by_agent: dict[str, dict[str, Any]] = {}
    perf_by_thread: dict[str, list[dict[str, Any]]] = {}
    std_usd_by_agent: dict[str, float] = {}

    if calls_db is not None:
        conn = sqlite3.connect(f"file:{calls_db}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        try:
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type='table'"
                ).fetchall()
            }
            if "agent_statistics" in tables:
                for row in conn.execute(
                    "SELECT session_id, agent_id, usage_json, cost_json FROM agent_statistics"
                ).fetchall():
                    stats_by_agent[row["agent_id"]] = {
                        "usage": _parse_json_safe(row["usage_json"]),
                        "cost": _parse_json_safe(row["cost_json"]),
                    }
            if "api_call_ledger" in tables and "cost_assessments" in tables:
                for row in conn.execute(
                    """
                    SELECT l.agent_id, l.thread_id, c.amount_decimal
                    FROM api_call_ledger l
                    JOIN cost_assessments c
                      ON c.ledger_kind = l.kind AND c.inference_id = l.inference_id
                    WHERE c.cost_kind = 'standard' AND c.currency = 'USD'
                      AND c.amount_decimal IS NOT NULL
                    """
                ).fetchall():
                    key = row["agent_id"] or row["thread_id"]
                    try:
                        std_usd_by_agent[key] = std_usd_by_agent.get(key, 0.0) + float(
                            row["amount_decimal"]
                        )
                    except (TypeError, ValueError):
                        pass
            if "api_call_ledger" in tables:
                for row in conn.execute(
                    """
                    SELECT kind, inference_id, thread_id, agent_id, billing_json, observation_json
                    FROM api_call_ledger
                    ORDER BY recorded_at ASC
                    """
                ).fetchall():
                    key = row["agent_id"] or row["thread_id"]
                    ledger_by_agent.setdefault(key, []).append(
                        {
                            "kind": row["kind"],
                            "inferenceId": row["inference_id"],
                            "threadId": row["thread_id"],
                            "agentId": row["agent_id"],
                            "billing": _parse_json_safe(row["billing_json"]),
                            "observation": _parse_json_safe(row["observation_json"]),
                        }
                    )
            if "performance_samples" in tables:
                for row in conn.execute(
                    """
                    SELECT thread_id, account_id, model_id, sent_model, reported_model,
                           effort, output_tokens, response_millis, purpose
                    FROM performance_samples
                    ORDER BY completed_at ASC
                    """
                ).fetchall():
                    perf_by_thread.setdefault(row["thread_id"], []).append(
                        {
                            "accountId": row["account_id"],
                            "modelId": row["model_id"],
                            "sentModel": row["sent_model"],
                            "reportedModel": row["reported_model"],
                            "effort": row["effort"],
                            "outputTokens": row["output_tokens"],
                            "responseMillis": row["response_millis"],
                            "purpose": row["purpose"],
                        }
                    )
        finally:
            conn.close()

    session_by_id = {
        s.get("sessionId"): s for s in catalog_sessions if isinstance(s.get("sessionId"), str)
    }

    members: list[dict[str, Any]] = []
    for agent in catalog_agents:
        aid = agent.get("agentId") or agent.get("threadId") or ""
        tid = agent.get("threadId") or aid
        parent_id = agent.get("parentAgentId")
        backend = agent.get("backend") if isinstance(agent.get("backend"), dict) else {}
        backend_kind = backend.get("kind")
        ref = backend.get("reference") if isinstance(backend.get("reference"), dict) else {}
        frozen = agent.get("frozenModel") if isinstance(agent.get("frozenModel"), dict) else {}
        if not frozen and isinstance(backend.get("config"), dict) and isinstance(backend["config"].get("route"), dict):
            frozen = backend["config"]["route"]
        if not frozen and isinstance(backend.get("route"), dict):
            frozen = backend["route"]

        ledger = ledger_by_agent.get(aid) or ledger_by_agent.get(tid) or []
        samples = perf_by_thread.get(tid, [])
        stats = stats_by_agent.get(aid, {})

        account_id = frozen.get("accountId") or ref.get("accountId")
        model_id = frozen.get("modelId")
        effort = frozen.get("effort")
        if not model_id and samples:
            account_id = account_id or samples[0].get("accountId")
            model_id = samples[0].get("modelId") or samples[0].get("reportedModel")
            effort = effort or samples[0].get("effort")
        if not model_id and ledger:
            obs = ledger[0].get("observation") or {}
            bill = ledger[0].get("billing") or {}
            account_id = account_id or obs.get("accountId") or bill.get("accountId")
            model_id = (
                obs.get("reportedModel")
                or obs.get("configuredModel")
                or bill.get("reportedModel")
                or bill.get("modelId")
            )
            effort = effort or obs.get("effort") or bill.get("effort")

        # Extract token sums and known standard USD if present
        input_tokens = 0
        cache_read_tokens = 0
        output_tokens = 0
        usage_obj = stats.get("usage") if isinstance(stats, dict) else None
        if isinstance(usage_obj, dict):
            measured = usage_obj.get("measured") or {}
            input_tokens = (measured.get("input") or {}).get("sum") or 0
            cache_read_tokens = (measured.get("cache_read") or {}).get("sum") or 0
            output_tokens = (measured.get("output") or {}).get("sum") or 0

        std_usd = None
        if aid in std_usd_by_agent:
            std_usd = f"${std_usd_by_agent[aid]:.5f}"
        elif tid in std_usd_by_agent:
            std_usd = f"${std_usd_by_agent[tid]:.5f}"

        sess = session_by_id.get(agent.get("sessionId"), {})
        title = agent.get("title") or (sess.get("title") if parent_id is None else "") or ""

        members.append(
            {
                "agentId": aid,
                "threadId": tid,
                "parentAgentId": parent_id,
                "isRoot": parent_id is None,
                "backendKind": backend_kind,
                "role": agent.get("role") or "unknown",
                "title": title,
                "explicitlyClosed": bool(agent.get("explicitlyClosed", False)),
                "accountId": account_id,
                "modelId": model_id,
                "effort": effort,
                "inferenceCount": len(ledger),
                "inputTokens": input_tokens,
                "cacheReadTokens": cache_read_tokens,
                "outputTokens": output_tokens,
                "standardUsd": std_usd,
            }
        )

    children = [m for m in members if not m["isRoot"]]
    explorers = [m for m in children if m["role"] == "explorer"]
    reviewers = [m for m in children if m["role"] == "reviewer"]

    verify_keywords = ("review", "verify", "accept", "audit", "独立审查", "独立验收", "审查", "验收", "复核", "核验")
    impl_keywords = ("implement", "fix", "实现", "修复", "改造", "新增")

    def is_acp_verifier(m: dict[str, Any]) -> bool:
        if m["role"] == "reviewer":
            return False
        title = (m.get("title") or "").lower()
        return any(kw in title for kw in verify_keywords) and not any(
            kw in title for kw in impl_keywords
        )

    acp_verifiers = [m for m in children if is_acp_verifier(m)]
    effective_verifiers = reviewers + [m for m in acp_verifiers if m not in reviewers]
    executors = [
        m
        for m in children
        if m["role"] in ("executor", "worktree_executor") and m not in effective_verifiers
    ]

    def fmt_model(m: dict[str, Any]) -> str:
        parts = [p for p in (m.get("accountId"), m.get("modelId")) if p]
        base = "/".join(parts) if parts else "unknown"
        if m.get("effort"):
            base += f" ({m['effort']})"
        return base

    return {
        "catalogFound": catalog_path.is_file(),
        "studioDbFound": studio_db is not None,
        "callsDbFound": calls_db is not None,
        "members": members,
        "evaluationsCount": len(evaluations),
        "signals": {
            "totalChildren": len(children),
            "explorerCount": len(explorers),
            "executorCount": len(executors),
            "reviewerCount": len(reviewers),
            "effectiveVerifierCount": len(effective_verifiers),
            "dispatchedExplorer": len(explorers) > 0,
            "dispatchedExecutor": len(executors) > 0,
            "dispatchedVerifier": len(effective_verifiers) > 0,
            "explorerModels": [fmt_model(m) for m in explorers],
            "executorModels": [fmt_model(m) for m in executors],
            "verifierModels": [fmt_model(m) for m in effective_verifiers],
            "allChildrenClosed": all(m["explicitlyClosed"] for m in children) if children else True,
        },
    }


def git_diff_stat(work_dir: Path) -> str:
    proc = subprocess.run(
        ["git", "status", "--short"],
        cwd=work_dir,
        capture_output=True,
        text=True,
    )
    diff = subprocess.run(
        ["git", "diff", "--stat"],
        cwd=work_dir,
        capture_output=True,
        text=True,
    )
    return (proc.stdout.strip() + "\n\n" + diff.stdout.strip()).strip()


def render_report_md(result: dict[str, Any]) -> str:
    sig = result["telemetry"]["signals"]
    oracle = result["oracle"]
    lines = [
        f"# Manual Bench Report: `{result['caseId']}` (`{result['tag']}`)",
        "",
        f"- **Timestamp (UTC)**: `{result['timestampUtc']}`",
        f"- **Git HEAD**: `{result['gitHead']}`",
        f"- **Backend**: `{result['backend']}` · **Account**: `{result['account']}`"
        + (f" · **Model**: `{result['model']}`" if result.get("model") else "")
        + (f" · **ACP Config**: `{result['acpConfig']}`" if result.get("acpConfig") else ""),
        f"- **Delegation**: `mode={result['delegationMode']}`, `preference={result['delegationPreference']}`",
        f"- **Instructions Mode**: `{result['instructionsMode']}`",
        f"- **CLI Exit Code**: `{result['cli']['exitCode']}` · **Wall Time**: `{result['cli']['elapsedSec']}s`",
        f"- **Oracle Verification**: `{'PASSED' if oracle['passed'] else 'FAILED'}` (exit `{oracle['exitCode']}`, `{oracle['elapsedSec']}s`)",
        "",
        "## 委派行为观测（零题面提示）",
        "",
        f"- 子智能体总数：`{sig['totalChildren']}`",
        f"- 派发探索者 (`explorer`)：`{'是' if sig['dispatchedExplorer'] else '否'}` ({sig['explorerCount']}) · 模型：`{', '.join(sig['explorerModels']) or '—'}`",
        f"- 派发执行者 (`executor`/`worktree_executor`)：`{'是' if sig['dispatchedExecutor'] else '否'}` ({sig['executorCount']}) · 模型：`{', '.join(sig['executorModels']) or '—'}`",
        f"- 派发独立审查/验收者：`{'是' if sig['dispatchedVerifier'] else '否'}` ({sig['effectiveVerifierCount']}，其中结构化 reviewer={sig['reviewerCount']}) · 模型：`{', '.join(sig['verifierModels']) or '—'}`",
        f"- 持久子成员全部关闭：`{sig['allChildrenClosed']}` · 评价记录数：`{result['telemetry']['evaluationsCount']}`",
        "",
        "## 成员明细",
        "",
        "| 角色 | 后端 | 标题 | 账号 / 模型 / 强度 | 推理次数 | 输入/缓存/输出 | 标准 USD | 已关闭 |",
        "| --- | --- | --- | --- | ---: | --- | ---: | --- |",
    ]
    for m in result["telemetry"]["members"]:
        model_desc = "/".join(p for p in (m.get("accountId"), m.get("modelId")) if p) or "—"
        if m.get("effort"):
            model_desc += f" ({m['effort']})"
        title = (m.get("title") or "").replace("|", "\\|").replace("\n", " ")[:48]
        toks = f"{m.get('inputTokens', 0)}/{m.get('cacheReadTokens', 0)}/{m.get('outputTokens', 0)}"
        usd = m.get("standardUsd") or "—"
        lines.append(
            f"| `{m['role']}` | `{m.get('backendKind') or '—'}` | {title} | `{model_desc}` | {m['inferenceCount']} | `{toks}` | `{usd}` | `{m['explicitlyClosed']}` |"
        )

    lines.extend(
        [
            "",
            "## 工作区变更摘要",
            "",
            "```text",
            result.get("gitSummary") or "(no changes)",
            "```",
            "",
        ]
    )
    if not oracle["passed"]:
        lines.extend(
            [
                "## Oracle 失败输出（尾部）",
                "",
                "```text",
                (oracle.get("stdout", "") + "\n" + oracle.get("stderr", "")).strip()[-3000:],
                "```",
                "",
            ]
        )
    return "\n".join(lines)


def cmd_list(_args: argparse.Namespace) -> int:
    cases = discover_cases()
    if not cases:
        print("No cases found.")
        return 0
    for cid, cdir in cases.items():
        meta = json.loads((cdir / "case.json").read_text(encoding="utf-8"))
        print(f"{cid}: {meta.get('title', '')}")
        if meta.get("description"):
            print(f"  {meta['description']}")
    return 0


def cmd_verify_case(args: argparse.Namespace) -> int:
    case_dir, meta = load_case(args.case)
    seed_cmd = meta["seedCheckCommand"]
    oracle_cmd = meta["oracleCommand"]
    with tempfile.TemporaryDirectory(prefix="manual-bench-verify-") as tmp:
        tmp_path = Path(tmp)
        seed_copy = tmp_path / "seed"
        shutil.copytree(case_dir / "seed", seed_copy)
        print(f"[1/2] Checking seed baseline passes: {' '.join(seed_cmd)}")
        seed_proc = subprocess.run(seed_cmd, cwd=seed_copy, capture_output=True, text=True)
        if seed_proc.returncode != 0:
            print(seed_proc.stdout)
            print(seed_proc.stderr, file=sys.stderr)
            raise SystemExit(f"Seed check failed with exit {seed_proc.returncode}")
        print("  -> seed baseline PASSED")

        print(f"[2/2] Checking unedited seed fails hidden oracle: {' '.join(oracle_cmd)}")
        oracle_res = run_oracle_check(
            seed_copy, case_dir / "oracle", oracle_cmd, tmp_path / "oracle-verify"
        )
        if oracle_res["passed"]:
            raise SystemExit("Oracle unexpectedly passed on unedited seed! Oracle is not discriminating.")
        print(f"  -> unedited seed FAILED oracle as expected (exit={oracle_res['exitCode']})")
    print(f"Case {args.case!r} fixture verified cleanly.")
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    case_dir, meta = load_case(args.case)
    anywk, mcp = resolve_binaries(Path(args.bin_dir) if args.bin_dir else None)
    if args.backend == "acp" and not mcp.is_file():
        raise SystemExit(
            f"Missing pl-studio-mcp binary at {mcp}. Build both:\n"
            "  cargo build --locked -p pl-studio-cli -p pl-studio-mcp --bin anywk --bin pl-studio-mcp"
        )

    source_home = Path(args.source_home).expanduser().resolve()
    ts = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    safe_tag = re.sub(r"[^a-zA-Z0-9._-]+", "-", args.tag)
    run_dir = Path(args.output_root).resolve() / f"{ts}-{args.case}-{safe_tag}"
    work_dir = run_dir / "workspace"
    studio_home = run_dir / "studio-home"
    verify_dir = run_dir / "oracle-verify"
    run_dir.mkdir(parents=True, exist_ok=False)

    init_seed_workspace(case_dir / "seed", work_dir)
    prepare_isolated_studio_home(
        source_home=source_home,
        dest_home=studio_home,
        delegation_mode="automatic",
        delegation_preference=args.delegation_preference,
    )

    env = os.environ.copy()
    env["PATH"] = f"{anywk.parent}{os.pathsep}{env.get('PATH', '')}"

    bootstrap_layout_and_catalogs(
        anywk=anywk,
        source_home=source_home,
        studio_home=studio_home,
        backend=args.backend,
        account=args.account,
        env=env,
    )

    instructions_mode = "builtin"
    keep_builtin = False
    if args.instructions_dir:
        instr_path = Path(args.instructions_dir).resolve()
        skills_path = Path(args.skills_dir).resolve() if args.skills_dir else None
        apply_instructions_override(anywk, studio_home, instr_path, skills_path, env)
        keep_builtin = True
        instructions_mode = f"override:{instr_path}"

    prompt_file = case_dir / "prompt.md"
    cmd: list[str] = [str(anywk)]
    if args.backend == "acp":
        cmd.extend(
            [
                "exec-acp",
                "--studio-home",
                str(studio_home),
                "--cwd",
                str(work_dir),
                "--account",
                args.account,
                "--no-default-user-skills",
                "--prompt-file",
                str(prompt_file),
            ]
        )
        if keep_builtin:
            cmd.append("--keep-builtin-resources")
        for cfg in args.acp_config:
            cmd.extend(["--config", cfg])
    else:
        if not args.model:
            raise SystemExit("--model is required when --backend native")
        native_export = run_dir / "native-export"
        cmd.extend(
            [
                "exec",
                "--studio-home",
                str(studio_home),
                "--cwd",
                str(work_dir),
                "--account",
                args.account,
                "--model",
                args.model,
                "--no-default-user-skills",
                "--output-dir",
                str(native_export),
                "--prompt-file",
                str(prompt_file),
            ]
        )
        if keep_builtin:
            cmd.append("--keep-builtin-resources")
        if args.reasoning_effort:
            cmd.extend(["--reasoning-effort", args.reasoning_effort])
        if args.timeout:
            cmd.extend(["--time-limit", str(args.timeout)])

    print(f"[manual-bench] run_dir = {run_dir}")
    print(f"[manual-bench] command = {' '.join(cmd)}")
    started = time.monotonic()
    timed_out = False
    try:
        proc = subprocess.run(
            cmd,
            cwd=REPO_ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=args.timeout if args.timeout else None,
        )
        exit_code = proc.returncode
        stdout_text = proc.stdout
        stderr_text = proc.stderr
    except subprocess.TimeoutExpired as exc:
        timed_out = True
        exit_code = 124
        stdout_text = exc.stdout.decode("utf-8", errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        stderr_text = exc.stderr.decode("utf-8", errors="replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
    elapsed = round(time.monotonic() - started, 3)

    (run_dir / "assistant_output.txt").write_text(stdout_text, encoding="utf-8")
    (run_dir / "cli_stderr.log").write_text(stderr_text, encoding="utf-8")

    telemetry = collect_studio_telemetry(studio_home)
    oracle = run_oracle_check(work_dir, case_dir / "oracle", meta["oracleCommand"], verify_dir)
    git_head = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    ).stdout.strip()

    result: dict[str, Any] = {
        "schemaVersion": 1,
        "timestampUtc": ts,
        "gitHead": git_head,
        "caseId": args.case,
        "tag": args.tag,
        "backend": args.backend,
        "account": args.account,
        "model": args.model,
        "acpConfig": args.acp_config,
        "delegationMode": "automatic",
        "delegationPreference": args.delegation_preference,
        "instructionsMode": instructions_mode,
        "runDir": str(run_dir),
        "cli": {
            "exitCode": exit_code,
            "timedOut": timed_out,
            "elapsedSec": elapsed,
            "assistantOutputBytes": len(stdout_text.encode("utf-8")),
        },
        "telemetry": telemetry,
        "oracle": {
            "command": oracle["command"],
            "exitCode": oracle["exitCode"],
            "passed": oracle["passed"],
            "elapsedSec": oracle["elapsedSec"],
        },
        "gitSummary": git_diff_stat(work_dir),
    }

    (run_dir / "oracle_stdout.log").write_text(oracle["stdout"], encoding="utf-8")
    (run_dir / "oracle_stderr.log").write_text(oracle["stderr"], encoding="utf-8")
    (run_dir / "result.json").write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    report_md = render_report_md({**result, "oracle": oracle})
    (run_dir / "report.md").write_text(report_md, encoding="utf-8")

    print()
    print(report_md)
    print(f"[manual-bench] saved result: {run_dir / 'result.json'}")
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    rows = []
    for raw in args.results:
        path = Path(raw)
        rows.append(json.loads(path.read_text(encoding="utf-8")))

    headers = [
        "Tag",
        "Backend",
        "Pref",
        "Oracle",
        "CLI Exit",
        "Wall(s)",
        "Children",
        "Explorer(Models)",
        "Executor(Models)",
        "Verifier(Models)",
        "Evals",
    ]
    print("| " + " | ".join(headers) + " |")
    print("| " + " | ".join(["---"] * len(headers)) + " |")
    for r in rows:
        sig = r["telemetry"]["signals"]
        exp = f"{sig['explorerCount']} ({', '.join(sig['explorerModels']) or '—'})"
        exe = f"{sig['executorCount']} ({', '.join(sig['executorModels']) or '—'})"
        ver = f"{sig['effectiveVerifierCount']} ({', '.join(sig['verifierModels']) or '—'})"
        print(
            "| "
            + " | ".join(
                [
                    f"`{r['tag']}`",
                    f"`{r['backend']}`",
                    f"`{r['delegationPreference']}`",
                    "PASS" if r["oracle"]["passed"] else "FAIL",
                    str(r["cli"]["exitCode"]),
                    str(r["cli"]["elapsedSec"]),
                    str(sig["totalChildren"]),
                    exp,
                    exe,
                    ver,
                    str(r["telemetry"]["evaluationsCount"]),
                ]
            )
            + " |"
        )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Anywork manual real-model benchmark runner")
    sub = parser.add_subparsers(dest="command", required=True)

    p_list = sub.add_parser("list", help="List available manual benchmark cases")
    p_list.set_defaults(func=cmd_list)

    p_verify = sub.add_parser("verify-case", help="Verify seed passes and unedited seed fails oracle")
    p_verify.add_argument("--case", required=True)
    p_verify.set_defaults(func=cmd_verify_case)

    p_run = sub.add_parser("run", help="Run one isolated real-model benchmark trial")
    p_run.add_argument("--case", required=True)
    p_run.add_argument("--backend", choices=("acp", "native"), required=True)
    p_run.add_argument("--account", required=True, help="Configured ACP or Native account ID")
    p_run.add_argument("--model", default=None, help="Model ID (required for --backend native)")
    p_run.add_argument("--reasoning-effort", default=None, help="Optional effort override for native")
    p_run.add_argument(
        "--acp-config",
        action="append",
        default=[],
        metavar="ID=VALUE",
        help="Repeatable ACP session config option passed to anywk exec-acp --config",
    )
    p_run.add_argument(
        "--delegation-preference",
        choices=("balanced", "economy", "fast"),
        default="balanced",
    )
    p_run.add_argument(
        "--source-home",
        default=str(Path.home() / ".anywork"),
        help="Source studio home to copy non-secret config from",
    )
    p_run.add_argument("--bin-dir", default=None, help="Directory containing anywk & pl-studio-mcp")
    p_run.add_argument(
        "--instructions-dir",
        default=None,
        help="Optional candidate instructions dir to overlay via --keep-builtin-resources",
    )
    p_run.add_argument(
        "--skills-dir",
        default=None,
        help="Optional candidate builtin skills dir to overlay with --instructions-dir",
    )
    p_run.add_argument("--timeout", type=int, default=900, help="Wall timeout in seconds")
    p_run.add_argument("--tag", default="trial", help="Short label for this trial")
    p_run.add_argument("--output-root", default=str(DEFAULT_OUTPUT_ROOT))
    p_run.set_defaults(func=cmd_run)

    p_cmp = sub.add_parser("compare", help="Compare two or more result.json files")
    p_cmp.add_argument("results", nargs="+")
    p_cmp.set_defaults(func=cmd_compare)

    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
