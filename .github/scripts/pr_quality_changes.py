#!/usr/bin/env python3
"""Classify PR Quality Gate jobs from Git path data and directory rules."""

from __future__ import annotations

import argparse
import json
import re
import os
import subprocess
import sys
from collections.abc import Iterable
from pathlib import Path

from pr_quality_release import is_release_only

OUTPUT_FLAGS = (
    "docs_policy",
    "release_configuration",
    "rust_checks",
    "linux_environment",
    "client_checks",
    "flutter_checks",
    "gui_generated",
    "linux_inputs",
    "remote_helpers",
    "linux_desktop",
    "linux_native",
    "windows_updater",
    "pages_preview",
    "rust_scale",
)

_ZERO_SHA = "0" * 40

_DOCS_EXACT = frozenset(
    {
        "CHANGELOG.md",
        "AGENTS.md",
        "CLAUDE.md",
        ".editorconfig",
        "LICENSE",
        "README.md",
        "code/anywork/README.md",
        "code/pl-studio-acceptance/DELEGATION.md",
        "code/pl-studio-runtime/THIRD_PARTY_NOTICES.md",
        "docker/linux/README.md",
    }
)
_DOCS_PREFIXES = (
    "design/",
    "site/",
)

_PAGES_EXACT = frozenset({
    ".github/workflows/pages.yml",
    "code/anywork/windows/runner/resources/app_icon.ico",
})
_SCALE_EXACT = frozenset({
    ".github/workflows/rust-scale.yml",
    ".github/workflows/rust-scale-checks.yml",
})

# Shared build inputs can change every consumer. Release metadata and frontend
# configuration have narrower owners and are classified before these rules.
_POLICY_EXACT = frozenset(
    {
        ".gitattributes",
        ".gitignore",
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        "code/anywork_previews/analysis_options.yaml",
        "code/anywork_previews/pubspec.lock",
        "code/anywork_previews/pubspec.yaml",
    }
)
_POLICY_PREFIXES = (
    ".cargo/",
    ".github/",
    "docker/",
    "xtask/",
    "code/pl-provider-fixture/",
)

_RELEASE_EXACT = frozenset(
    {
        ".release-please-manifest.json",
        "release-please-config.json",
        "studio-version.txt",
        ".github/workflows/studio-release.yml",
        ".github/workflows/studio-release-publish.yml",
        ".github/workflows/studio-anywk-build.yml",
        ".github/workflows/macos-release-build.yml",
        ".github/workflows/macos-release-package.yml",
        ".github/workflows/rc-build.yml",
        ".github/workflows/pages.yml",
        ".github/actions/restore-studio-anywk/action.yml",
    }
)

_GUI_DEPENDENCIES = frozenset(
    {"code/anywork/pubspec.yaml", "code/anywork/pubspec.lock"}
)
_GUI_GENERATORS = frozenset(
    {"code/anywork/build.yaml", "code/anywork/l10n.yaml"}
)

_RUST_EXACT = frozenset(
    {
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        "rustfmt.toml",
    }
)
_RUST_PREFIXES = (
    "code/any-agent/",
    "code/pl-",
    "code/tools/",
    "code/model-protocols/",
    "code/anywork/rust/",
    "code/anywork/lib/src/rust/",
)

# Desktop journeys own the normal flows removed from these crates' Rust tests.
_DESKTOP_RUST_PREFIXES = (
    "code/any-agent/",
    # Include removals when comparing the SDK migration against older bases.
    "code/pl-core/",
    "code/pl-agent-loop/",
    "code/pl-model/",
    "code/pl-model-auth/",
    "code/model-protocols/",
    "code/pl-acp-install/",
    "code/pl-studio-connectors/",
    "code/pl-studio-migration/",
    "code/pl-studio-protocol/",
    "code/pl-studio-runtime/",
)

_BRIDGE_EXACT = frozenset(
    {
        "code/anywork/lib/src/app/app_composition.dart",
        "code/anywork/lib/src/app/frb_startup_host.dart",
    }
)
_BRIDGE_PREFIXES = (
    "code/pl-studio-bridge/",
    "code/anywork/rust/",
    "code/anywork/lib/src/rust/",
    "code/anywork/lib/src/infrastructure/frb/",
)

_FULL_PREFIXES = (
    "code/pl-dev-support/",
    "code/pl-studio-acceptance/",
    "xtask/",
)

_NATIVE_EXACT = frozenset(
    {
        "code/anywork/lib/src/app/studio_host_lifecycle.dart",
        "code/anywork/tool/native_shutdown_main.dart",
    }
)

# The synthetic installer job also protects its production launch/shutdown
# boundary. Keep existing Rust/frontend selections for these paths intact.
_WINDOWS_UPDATER_EXACT = frozenset({
    ".github/scripts/test-windows-updater.ps1",
    ".github/scripts/studio-package-tools.ps1",
    "code/anywork/lib/src/app/studio_host_lifecycle.dart",
    "code/anywork/lib/src/app/studio_shutdown.dart",
    "code/anywork/rust/src/api/studio/handlers/updater.rs",
    "code/anywork/rust/src/api/studio/handlers/lifecycle.rs",
    "code/anywork/test/unit/studio_shutdown_scope_test.dart",
})
_WINDOWS_UPDATER_PREFIXES = (
    "code/anywork/windows/",
    "code/anywork/runner_common/",
    "code/pl-studio-update/",
    "code/pl-studio-runtime/src/studio/runtime/updater/",
    "code/pl-studio-runtime/src/studio/runtime/lifecycle/",
    "code/pl-studio-runtime/tests/runtime_updater",
    "code/pl-studio-runtime/tests/integration/updater",
)


def _posix(path: str) -> str:
    normalized = path.replace("\\", "/")
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized


def _has_prefix(path: str, prefixes: Iterable[str]) -> bool:
    return any(path == prefix.rstrip("/") or path.startswith(prefix) for prefix in prefixes)


def _requires_pages_preview(path: str) -> bool:
    directory, _, name = path.rpartition("/")
    return (
        path in _PAGES_EXACT
        or path.startswith(
            ("site/", "code/anywork/assets/", "benchmarks/harbor/reports/", "benchmarks/harbor/schema/")
        )
        or (directory == "design/assets" and name.startswith("readme-") and name.endswith(".png"))
    )


def _is_pure_test_path(path: str) -> bool:
    # Test-local helpers and fixture data have the same consumers as their
    # enclosing Cargo integration tests. A module named src/tests.rs (or a
    # src/tests/ directory) has no such meaning without inspecting its cfg.
    if not _has_prefix(path, _RUST_PREFIXES):
        return False
    package, separator, _ = path.partition("/tests/")
    root = Path(__file__).resolve().parents[2]
    # The manifest also identifies nested downstream fixture crates. If the
    # package was removed, retain the conservative production classification.
    return bool(separator) and (root / package / "Cargo.toml").is_file()


def classify_path(path: str) -> frozenset[str]:
    """Return category tags for one repository-relative path."""
    path = _posix(path)
    if not path or path.endswith("/"):
        return frozenset({"unknown"})
    # Repository guidance is not a runtime input. Embedded runtime assets are:
    # a README or skill under assets/ must retain its Rust production checks.
    name = path.rsplit("/", 1)[-1]
    documentation = (
        path in _DOCS_EXACT
        or _has_prefix(path, _DOCS_PREFIXES)
        or (
            _has_prefix(path, (".agents/",))
            and path.endswith((".md", ".yml", ".yaml"))
        )
        or (
            path.startswith("code/")
            and "/assets/" not in path
            and name in {"README.md", "README.zh-CN.md", "README.en.md"}
        )
    )
    if documentation:
        return frozenset({"docs"})
    # Harbor is an optional local manual integration. Neither its Python tests
    # nor its Docker task environments belong to the product PR CI.
    if path.startswith(("integrations/harbor/", "benchmarks/harbor/")):
        return frozenset({"docs" if path.endswith("README.md") else "manual"})
    tags: set[str] = set()
    if path in _WINDOWS_UPDATER_EXACT or _has_prefix(path, _WINDOWS_UPDATER_PREFIXES):
        tags.add("windows_updater")
    if path in _RELEASE_EXACT or path.startswith(".github/scripts/studio-"):
        return frozenset(tags | {"release"})

    if path in _POLICY_EXACT or _has_prefix(path, _POLICY_PREFIXES):
        tags.add("policy")
    if _has_prefix(path, _FULL_PREFIXES):
        tags.add("full")
    pure_test = _is_pure_test_path(path)
    if path in _RUST_EXACT or _has_prefix(path, _RUST_PREFIXES):
        tags.add("rust")
        if not pure_test and _has_prefix(path, _DESKTOP_RUST_PREFIXES):
            tags.add("desktop")
    if not pure_test and (path in _BRIDGE_EXACT or _has_prefix(path, _BRIDGE_PREFIXES)):
        tags.add("bridge")
    if _has_prefix(path, ("code/anywork/", "code/anywork_previews/")) and not path.startswith(
        "code/anywork/rust/"
    ):
        tags.add("flutter")
    if path.startswith("code/anywork_client/"):
        tags.add("client")
        # App consumes the Client API and shared test transports. Individual
        # Client test entrypoints and analyzer options have no App consumers.
        if _has_prefix(
            path, ("code/anywork_client/lib/", "code/anywork_client/test/support/")
        ) or name in {"pubspec.yaml", "pubspec.lock"}:
            tags.add("flutter")
    if path in _GUI_DEPENDENCIES:
        tags.add("bridge")
    # Any app library may define or influence Riverpod, Freezed, or router
    # output; localization resources feed gen-l10n. Classify by path rather
    # than reading the current file so deletions and renames remain covered.
    if path in _GUI_GENERATORS or (
        path.startswith("code/anywork/lib/") and path.endswith((".dart", ".arb"))
    ):
        tags.add("generated")
    if path in _NATIVE_EXACT:
        tags.add("native_exact")
    if path.startswith("code/anywork/linux/"):
        tags.add("linux")
    if path.startswith("code/anywork/runner_common/"):
        tags.add("runner_common")
    if path.startswith("code/anywork/integration_test/"):
        tags.add("integration")
    if path.startswith("code/anywork/tool/") and path not in _NATIVE_EXACT:
        tags.add("tool")
    if not tags:
        tags.add("unknown")
    return frozenset(tags)


def _empty_flags() -> dict[str, bool]:
    return {name: False for name in OUTPUT_FLAGS}


def _full_flags() -> dict[str, bool]:
    flags = {name: True for name in OUTPUT_FLAGS}
    return flags


def plan_from_paths(paths: Iterable[str], *, event_name: str) -> dict[str, object]:
    normalized = [_posix(path) for path in paths if _posix(path)]
    is_pr = event_name == "pull_request"
    pr_only_flags = {
        "pages_preview": is_pr and any(_requires_pages_preview(path) for path in normalized),
        "rust_scale": is_pr and any(path in _SCALE_EXACT for path in normalized),
    }
    if not normalized:
        flags = _full_flags() | pr_only_flags
        return _finish(
            flags,
            event_name=event_name,
            plan="full",
            reason="missing, empty, or unclassifiable diff; run the full applicable suite",
        )

    tags: set[str] = set()
    for path in normalized:
        tags.update(classify_path(path))

    if "unknown" in tags or "policy" in tags or "full" in tags:
        flags = _full_flags() | pr_only_flags
        reason = "unknown path category or shared build/fixture/CI input"
        return _finish(flags, event_name=event_name, plan="full", reason=reason)

    if tags == {"docs"}:
        flags = _empty_flags() | pr_only_flags
        flags["docs_policy"] = True
        return _finish(
            flags,
            event_name=event_name,
            plan="docs-only",
            reason="all paths are design or documentation",
        )

    flags = _empty_flags() | pr_only_flags
    if "docs" in tags:
        flags["docs_policy"] = True
    if "release" in tags:
        flags["release_configuration"] = True
    if "windows_updater" in tags:
        flags["windows_updater"] = True
    if "rust" in tags:
        flags["rust_checks"] = True
    if "desktop" in tags:
        flags["linux_desktop"] = True
    if "flutter" in tags:
        flags["flutter_checks"] = True
    if "client" in tags:
        flags["client_checks"] = True
    if "generated" in tags:
        flags["gui_generated"] = True
    if "bridge" in tags:
        flags["flutter_checks"] = True
        flags["gui_generated"] = True
        flags["linux_desktop"] = True
        flags["linux_native"] = True
    if "native_exact" in tags:
        flags["flutter_checks"] = True
        flags["linux_native"] = True
    if "linux" in tags:
        flags["flutter_checks"] = True
        flags["linux_desktop"] = True
        flags["linux_native"] = True
    if "runner_common" in tags:
        flags["flutter_checks"] = True
        flags["linux_desktop"] = True
        flags["linux_native"] = True
    if "integration" in tags:
        flags["flutter_checks"] = True
        flags["linux_desktop"] = True
    if "tool" in tags:
        flags["flutter_checks"] = True
        flags["linux_desktop"] = True
    flags["remote_helpers"] = flags["linux_desktop"] or flags["linux_native"]
    flags["linux_inputs"] = flags["gui_generated"] or flags["remote_helpers"]
    flags["linux_environment"] = (
        flags["client_checks"] or flags["flutter_checks"] or flags["rust_checks"] or flags["linux_inputs"]
    )
    plan_name = "+".join(name for name in OUTPUT_FLAGS if flags[name]) or "classified"
    return _finish(
        flags,
        event_name=event_name,
        plan=plan_name or "full",
        reason="directory rules selected the applicable heavy jobs",
    )


def _finish(
    flags: dict[str, bool], *, event_name: str, plan: str, reason: str
) -> dict[str, object]:
    required = ["changes"]
    if flags["docs_policy"]:
        required.append("docs-policy")
    if event_name == "pull_request":
        required.append("pr-title")
    jobs_by_flag = (
        ("release_configuration", "release-configuration"),
        ("rust_checks", "rust-checks"),
        ("rust_checks", "platform-rust-checks"),
        ("linux_environment", "linux-environment"),
        ("flutter_checks", "flutter-checks"),
        ("gui_generated", "gui-generated"),
        ("linux_inputs", "linux-inputs"),
        ("remote_helpers", "remote-helpers"),
        ("linux_desktop", "linux-desktop"),
        ("linux_native", "linux-native"),
        ("windows_updater", "windows-updater"),
        ("pages_preview", "pages-preview"),
        ("rust_scale", "rust-scale"),
    )
    for flag, job in jobs_by_flag:
        if flags[flag] or (flag == "flutter_checks" and flags["client_checks"]):
            required.append(job)
    if flags["linux_desktop"] or flags["linux_native"]:
        required.append("linux-test-inputs")
    return {
        **flags,
        "required_jobs": tuple(required),
        "plan": plan,
        "reason": reason,
        "release_only": False,
    }


def _is_missing_sha(value: str | None) -> bool:
    if not value:
        return True
    return value == _ZERO_SHA or set(value) == {"0"}


def parse_name_status(parts: list[str]) -> list[str] | None:
    """Include both sides of moves/copies; reject incomplete or unmerged data."""
    paths: list[str] = []
    index = 0
    while index < len(parts):
        status = parts[index]
        if not status:
            return None
        code = status[0]
        if code not in {"A", "M", "D", "T", "R", "C"}:
            return None
        count = 2 if code in {"R", "C"} else 1
        if index + count >= len(parts):
            return None
        names = parts[index + 1:index + 1 + count]
        if not all(names):
            return None
        paths.extend(names)
        index += 1 + count
    return paths


def changed_paths(base: str, head: str, *, git_dir: str | None = None) -> list[str] | None:
    if _is_missing_sha(base) or _is_missing_sha(head):
        return None
    command = [
        "git",
        "diff",
        "--name-status",
        "-z",
        f"{base}...{head}",
    ]
    try:
        payload = subprocess.check_output(command, cwd=git_dir)
    except (OSError, subprocess.CalledProcessError):
        return None
    parts = [item.decode("utf-8") for item in payload.split(b"\0") if item]
    return parse_name_status(parts)


def write_github_output(plan: dict[str, object], stream) -> None:
    for name in OUTPUT_FLAGS:
        stream.write(f"{name}={'true' if plan[name] else 'false'}\n")
    stream.write("required_jobs=" + ",".join(plan["required_jobs"]) + "\n")
    stream.write(f"plan={plan['plan']}\n")
    stream.write(f"reason={plan['reason']}\n")
    stream.write(f"release_only={'true' if plan['release_only'] else 'false'}\n")


def only_benchmark_reports(paths: list[str]) -> bool:
    return bool(paths) and all(re.fullmatch(
        r"benchmarks/harbor/(reports/[0-9]{4}/[^/]+[.]json|experiments/[^/]+/[^/]+[.](md|json))",
        path,
    ) for path in paths)


def verified_report_update(
    event_path: str, repository: str, base: str, git_dir: str | None,
) -> list[str] | None:
    """Reuse a completed PR gate only for a data-only fast-forward on the same base."""
    try:
        event = json.loads(Path(event_path).read_text())
        if event["action"] != "synchronize":
            return None
        before, after = event["before"], event["pull_request"]["head"]["sha"]
        if not all(re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (before, after, base)):
            return None
        subprocess.run(
            ["git", "merge-base", "--is-ancestor", before, after],
            cwd=git_dir, check=True, timeout=15,
        )
        delta = changed_paths(before, after, git_dir=git_dir)
        if not only_benchmark_reports(delta):
            return None
        # Workflow runs for fork PRs may have an empty pull_requests array.
        # The run title records the PR number and the tested base independently.
        endpoint = (
            f"repos/{repository}/actions/workflows/pr-quality.yml/runs"
            f"?event=pull_request&head_sha={before}&per_page=1"
        )
        runs = json.loads(subprocess.check_output(
            ["gh", "api", endpoint], timeout=20,
        ))["workflow_runs"]
        previous = runs[0]
        if (
            previous["head_sha"] == before
            and previous["display_title"] == f"PR Quality Gate #{event['number']} @ {base}"
            and previous["conclusion"] == "success"
            and previous["status"] == "completed"
        ):
            return delta
    except (OSError, ValueError, TypeError, KeyError, IndexError, subprocess.SubprocessError):
        pass  # No usable evidence. Classify the full PR as usual.
    return None


def plan_for_event(
    paths: list[str], *, event_name: str, base: str, head: str, repository: str,
    ref: str, event_path: str, git_dir: str | None = None,
) -> dict[str, object]:
    if only_benchmark_reports(paths):
        return {
            **plan_from_paths(paths, event_name=event_name),
            "plan": "report-update",
            "reason": "only benchmark reports changed",
        }
    if event_name == "pull_request" and paths and event_path:
        delta = verified_report_update(event_path, repository, base, git_dir)
        if delta:
            return {
                **plan_from_paths(delta, event_name=event_name),
                "plan": "report-update",
                "reason": "previous gate passed on the same base; only benchmark reports changed",
            }
    if is_release_only(
        event_name=event_name, base=base, head=head, paths=paths,
        repository=repository, ref=ref, event_path=event_path, git_dir=git_dir,
    ):
        return {
            **_empty_flags(),
            "required_jobs": ("changes",),
            "plan": "release-only",
            "reason": "verified Release Please version-only change; quality jobs are skipped",
            "release_only": True,
        }
    return plan_from_paths(paths, event_name=event_name)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--event-name", default=os.environ.get("EVENT_NAME", ""))
    parser.add_argument("--base-sha", default=os.environ.get("BASE_SHA", ""))
    parser.add_argument("--head-sha", default=os.environ.get("HEAD_SHA", ""))
    parser.add_argument(
        "--paths-file",
        help="Read NUL-separated paths instead of git; used by tests",
    )
    args = parser.parse_args(argv)

    if args.paths_file:
        if args.paths_file == "-":
            data = sys.stdin.buffer.read()
        else:
            data = Path(args.paths_file).read_bytes()
        paths = [path.decode("utf-8") for path in data.split(b"\0") if path]
    else:
        paths = changed_paths(args.base_sha, args.head_sha)
        if paths is None:
            paths = []

    plan = plan_for_event(
        paths, event_name=args.event_name, base=args.base_sha, head=args.head_sha,
        repository=os.environ.get("GITHUB_REPOSITORY", ""),
        ref=os.environ.get("GITHUB_REF", ""),
        event_path=os.environ.get("GITHUB_EVENT_PATH", ""),
    )
    output_path = os.environ.get("GITHUB_OUTPUT")
    if output_path:
        with open(output_path, "a", encoding="utf-8") as handle:
            write_github_output(plan, handle)
    write_github_output(plan, sys.stdout)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
