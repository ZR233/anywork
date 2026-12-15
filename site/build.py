"""Assemble and verify the static GitHub Pages bundle for anywork."""

from __future__ import annotations

import argparse
import json
import math
import re
import shutil
import struct
import sys
from datetime import datetime
from html.parser import HTMLParser
from pathlib import Path

from jsonschema import Draft202012Validator

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"

STATIC_FILES = (
    "index.html",
    "styles.css",
    "app.js",
    "benchmarks/index.html",
    "benchmarks/benchmarks.css",
    "benchmarks/benchmarks.js",
    "benchmarks/history.js",
    "vendor/echarts.min.js",
    "vendor/LICENSE-echarts.txt",
)

COPIED_ASSETS = (
    ("code/anywork/assets/branding/anywork-startup-cat.webp", "assets/anywork-startup-cat.webp"),
    ("code/anywork/assets/branding/anywork-startup-cat.png", "assets/anywork-startup-cat.png"),
    ("design/assets/readme-workspace.png", "assets/readme-workspace.png"),
    ("design/assets/readme-agent-evaluation.png", "assets/readme-agent-evaluation.png"),
    ("design/assets/readme-model-evaluations.png", "assets/readme-model-evaluations.png"),
    ("design/assets/readme-workflow-editor.png", "assets/readme-workflow-editor.png"),
    ("code/anywork/lib/assets/provider-logos/openai.svg", "assets/providers/openai.svg"),
    ("code/anywork/lib/assets/provider-logos/deepseek.svg", "assets/providers/deepseek.svg"),
    ("code/anywork/lib/assets/provider-logos/xai.svg", "assets/providers/xai.svg"),
    ("code/anywork/lib/assets/provider-logos/zhipu.svg", "assets/providers/zhipu.svg"),
    ("code/anywork/lib/assets/provider-logos/mimo.svg", "assets/providers/mimo.svg"),
)

ICON_TARGETS = {
    32: "assets/favicon-32.png",
    128: "assets/app-icon-128.png",
    256: "assets/app-icon-256.png",
}

SAFE_ID_RE = re.compile(r"^[A-Za-z0-9._-]{4,128}$")
SENSITIVE_PATTERNS = (
    re.compile(r"(?:^|[\s\"'(=])/(?:home|Users|root|tmp|var|private)/"),
    re.compile(r"[A-Za-z]:\\(?:Users|Windows|Program Files)\\", re.IGNORECASE),
    re.compile(r"\b(?:sk-[A-Za-z0-9_-]{12,}|gh[pous]_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_-]{20,})\b"),
    re.compile(r"\bBearer\s+[A-Za-z0-9._-]{12,}\b", re.IGNORECASE),
)

HISTORY_SCHEMA = (
    Path(__file__).resolve().parents[1]
    / "benchmarks/harbor/schema/history-report.v1.schema.json"
)
HISTORY_VALIDATOR = Draft202012Validator(
    json.loads(HISTORY_SCHEMA.read_text(encoding="utf-8"))
)


class LocalAssetCollector(HTMLParser):
    """Collect relative asset references from HTML tags."""

    def __init__(self) -> None:
        super().__init__()
        self.references: set[str] = set()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        for attr, raw_value in attrs:
            if not raw_value:
                continue
            if attr in {"src", "href", "poster"}:
                self._record(raw_value)
            elif attr == "srcset":
                for candidate in raw_value.split(","):
                    tokens = candidate.strip().split()
                    if tokens:
                        self._record(tokens[0])

    def _record(self, url: str) -> None:
        value = url.strip()
        if not value or value.startswith(("#", "http://", "https://", "mailto:", "data:")):
            return
        clean = value.split("#", 1)[0].split("?", 1)[0]
        if clean:
            self.references.add(clean)


def extract_ico_png_frames(ico_path: Path, out_dir: Path) -> None:
    data = ico_path.read_bytes()
    if len(data) < 6:
        raise ValueError(f"Invalid ICO header: {ico_path}")
    reserved, icon_type, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or icon_type != 1 or count == 0:
        raise ValueError(f"Unexpected ICO directory header in {ico_path}")

    frames: dict[int, bytes] = {}
    for index in range(count):
        entry_offset = 6 + index * 16
        width_raw, height_raw, _, _, _, _, size, offset = struct.unpack_from(
            "<BBBBHHII", data, entry_offset
        )
        width = width_raw or 256
        height = height_raw or 256
        payload = data[offset : offset + size]
        if width == height and payload.startswith(PNG_SIGNATURE):
            frames[width] = payload

    for dimension, rel_dest in ICON_TARGETS.items():
        payload = frames.get(dimension)
        if payload is None:
            raise RuntimeError(
                f"Expected {dimension}x{dimension} PNG frame inside {ico_path}, found {sorted(frames)}"
            )
        target = out_dir / rel_dest
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(payload)


def _assert_sanitized(value: object, source: Path, path: str = "$") -> None:
    if isinstance(value, dict):
        for key, item in value.items():
            _assert_sanitized(item, source, f"{path}.{key}")
    elif isinstance(value, list):
        for idx, item in enumerate(value):
            _assert_sanitized(item, source, f"{path}[{idx}]")
    elif isinstance(value, float) and not math.isfinite(value):
        raise ValueError(f"Non-finite number at {path} in {source}")
    elif isinstance(value, str):
        for pattern in SENSITIVE_PATTERNS:
            if pattern.search(value):
                raise ValueError(f"Sensitive path or credential detected at {path} in {source}")


def _validate_history_report(report: object, source: Path) -> dict:
    error = next(HISTORY_VALIDATOR.iter_errors(report), None)
    if error is not None:
        raise ValueError(
            f"Invalid benchmark report at {error.json_path} in {source}: {error.validator}"
        )
    _assert_sanitized(report, source)
    if not SAFE_ID_RE.fullmatch(report["runId"]):
        raise ValueError(f"Unsafe benchmark runId in {source}")
    datetime.fromisoformat(report["recordedAt"])
    ids = sorted(report["taskIds"])
    if len(set(ids)) != len(ids) or not report["model"].strip():
        raise ValueError(f"Invalid benchmark taskIds or model in {source}")
    seen = set()
    for variant in report["variants"]:
        key = variant["variant"]
        if key in seen or sorted(row["taskId"] for row in variant["tasks"]) != ids:
            raise ValueError(
                f"Duplicate variant or mismatched tasks for {key} in {source}"
            )
        if sum(row["scheduled"] for row in variant["tasks"]) != variant["scheduled"]:
            raise ValueError(f"Mismatched scheduled counts for {key} in {source}")
        seen.add(key)
    return report


def _compact_variant(variant: dict) -> dict:
    # 包含未通过的实测任务。成功任务的 P50 不能代替整轮的平均耗时。
    measured = [task for task in variant["tasks"] if task["scheduled"]]
    mean = None
    if measured and all(task["wallMsMean"] is not None for task in measured):
        mean = (
            sum(task["wallMsMean"] * task["scheduled"] for task in measured)
            / variant["scheduled"]
        )
    return {**{k: v for k, v in variant.items() if k != "tasks"}, "wallMsMean": mean}


def assemble_benchmarks_data(reports_dir: Path, out_dir: Path) -> int:
    data_dir = out_dir / "benchmarks" / "data"
    runs_dir = data_dir / "runs"
    runs_dir.mkdir(parents=True, exist_ok=True)

    reports: list[dict] = []
    seen_ids: set[str] = set()
    if reports_dir.is_dir():
        for path in sorted(reports_dir.rglob("*.json")):
            if path.is_symlink():
                raise ValueError(f"Refusing symlink benchmark report: {path}")
            raw = json.loads(path.read_text(encoding="utf-8"))
            report = _validate_history_report(raw, path)
            run_id = report["runId"]
            if run_id in seen_ids:
                raise ValueError(f"Duplicate benchmark runId '{run_id}' in {path}")
            seen_ids.add(run_id)
            reports.append(report)

    reports.sort(
        key=lambda item: (datetime.fromisoformat(item["recordedAt"]), item["runId"])
    )

    index_runs: list[dict] = []
    for report in reports:
        run_id = report["runId"]
        (runs_dir / f"{run_id}.json").write_text(
            json.dumps(
                report, ensure_ascii=False, separators=(",", ":"), allow_nan=False
            ),
            encoding="utf-8",
        )
        index_runs.append(
            {
                **report,
                "variants": [
                    _compact_variant(variant) for variant in report["variants"]
                ],
            }
        )

    index_payload = {"schemaVersion": 1, "runs": index_runs}
    (data_dir / "index.json").write_text(
        json.dumps(index_payload, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    return len(reports)


def _resolve_ref(out_resolved: Path, base_dir: Path, ref: str) -> tuple[bool, str]:
    candidate = (base_dir / ref).resolve()
    try:
        candidate.relative_to(out_resolved)
    except ValueError:
        return False, f"{ref} (escapes output root)"
    if candidate.is_dir():
        candidate = candidate / "index.html"
    if not candidate.is_file() or candidate.stat().st_size == 0:
        return False, ref
    return True, ""


def verify_bundle(out_dir: Path) -> None:
    out_resolved = out_dir.resolve()
    missing: list[str] = []

    html_pages = (
        out_dir / "index.html",
        out_dir / "benchmarks" / "index.html",
    )
    for page in html_pages:
        collector = LocalAssetCollector()
        collector.feed(page.read_text(encoding="utf-8"))
        for ref in sorted(collector.references):
            ok, reason = _resolve_ref(out_resolved, page.parent, ref)
            if not ok:
                missing.append(f"{page.relative_to(out_dir)} -> {reason}")

    app_js = (out_dir / "app.js").read_text(encoding="utf-8")
    for match in re.finditer(r"""["'](\./assets/[^"']+|assets/[^"']+)["']""", app_js):
        ok, reason = _resolve_ref(out_resolved, out_dir, match.group(1))
        if not ok:
            missing.append(f"app.js -> {reason}")

    bench_index = out_dir / "benchmarks" / "data" / "index.json"
    if not bench_index.is_file() or bench_index.stat().st_size == 0:
        missing.append("benchmarks/data/index.json")

    if missing:
        raise RuntimeError(f"Broken or empty local asset references: {', '.join(missing)}")


def build_site(
    repo_root: Path, out_dir: Path, *, reports_dir: Path | None = None
) -> int:
    site_dir = repo_root / "site"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    for rel_file in STATIC_FILES:
        src = site_dir / rel_file
        if not src.is_file():
            raise FileNotFoundError(f"Missing site source file: {src}")
        dest = out_dir / rel_file
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dest)

    for rel_src, rel_dest in COPIED_ASSETS:
        src = repo_root / rel_src
        if not src.is_file():
            raise FileNotFoundError(f"Missing repository asset: {src}")
        dest = out_dir / rel_dest
        dest.parent.mkdir(parents=True, exist_ok=True)
        if rel_dest == "assets/providers/mimo.svg":
            svg_text = src.read_text(encoding="utf-8").replace(
                'viewBox="0 0 152 132"', 'viewBox="8 56 136 20"'
            )
            dest.write_text(svg_text, encoding="utf-8")
        else:
            shutil.copy2(src, dest)

    ico_path = repo_root / "code/anywork/windows/runner/resources/app_icon.ico"
    if not ico_path.is_file():
        raise FileNotFoundError(f"Missing application icon: {ico_path}")
    extract_ico_png_frames(ico_path, out_dir)

    resolved_reports = (
        reports_dir if reports_dir is not None else (repo_root / "benchmarks/harbor/reports")
    )
    report_count = assemble_benchmarks_data(resolved_reports, out_dir)

    verify_bundle(out_dir)
    return report_count


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        type=Path,
        default=repo_root / "target" / "pages",
        help="Destination directory for assembled GitHub Pages files",
    )
    parser.add_argument(
        "--reports-dir",
        type=Path,
        help="Optional override directory for Harbor history reports JSON files",
    )
    args = parser.parse_args()
    out_dir = args.out if args.out.is_absolute() else (Path.cwd() / args.out)
    reports_dir = (
        None
        if args.reports_dir is None
        else (args.reports_dir if args.reports_dir.is_absolute() else (Path.cwd() / args.reports_dir))
    )
    count = build_site(repo_root, out_dir, reports_dir=reports_dir)
    print(f"Assembled verified GitHub Pages bundle at {out_dir} ({count} benchmark reports)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
