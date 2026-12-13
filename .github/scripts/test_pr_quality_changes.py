#!/usr/bin/env python3
"""Behavioral classes for PR Quality Gate path classification."""

from __future__ import annotations

import json
import tempfile
from unittest.mock import patch
from io import StringIO
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from pr_quality_changes import (  # noqa: E402
    OUTPUT_FLAGS,
    classify_path,
    parse_name_status,
    plan_for_event,
    plan_from_paths,
    write_github_output,
    verified_report_update,
)


class PlanFromPathsTest(unittest.TestCase):
    def test_report_only_event_skips_policy_tests_but_keeps_page_validation(self):
        report = "benchmarks/harbor/reports/2026/run.json"
        for event in ("pull_request", "push", "merge_group"):
            plan = plan_for_event(
                [report, "benchmarks/harbor/experiments/ab/data.json"],
                event_name=event, base="", head="", repository="", ref="", event_path="",
            )
            self.assertEqual(plan["plan"], "report-update")
            self.assertEqual(plan["pages_preview"], event == "pull_request")
        mixed = plan_for_event(
            [report, ".github/workflows/pr-quality.yml"], event_name="pull_request",
            base="", head="", repository="", ref="", event_path="",
        )
        self.assertEqual(mixed["plan"], "full")

    def test_report_update_requires_a_successful_same_base_gate_and_only_report_paths(self):
        base, before, after = "a" * 40, "b" * 40, "c" * 40
        event = {"action": "synchronize", "number": 42, "before": before,
                 "pull_request": {"head": {"sha": after}}}
        report = "benchmarks/harbor/reports/2026/run.json"
        passed = {"head_sha": before, "display_title": f"PR Quality Gate #42 @ {base}",
                  "status": "completed", "conclusion": "success"}
        with tempfile.TemporaryDirectory() as tmp, patch("pr_quality_changes.subprocess.run"), \
                patch("pr_quality_changes.subprocess.check_output") as output:
            path = Path(tmp) / "event.json"
            path.write_text(json.dumps(event))
            for delta, change, expected in (
                ([report], {}, [report]),
                ([report, "code/app/src/lib.rs"], {}, None),
                ([report], {"conclusion": "failure"}, None),
                ([report], {"status": "in_progress"}, None),
                ([report], {"display_title": "PR Quality Gate #42 @ old"}, None),
                ([report], {"head_sha": after}, None),
            ):
                with self.subTest(delta=delta, change=change):
                    output.side_effect = [
                        b"".join(b"M\0" + item.encode() + b"\0" for item in delta),
                        json.dumps({"workflow_runs": [passed | change]}),
                    ]
                    self.assertEqual(verified_report_update(str(path), "org/repo", base, tmp), expected)
        self.assertEqual(self.plan(report)["required_jobs"], ("changes", "pr-title", "pages-preview"))

    def test_harbor_is_local_manual_and_does_not_select_product_ci(self):
        plan = plan_from_paths([
            "integrations/harbor/src/anywork_harbor/agent.py",
            "integrations/harbor/tests/test_agent.py",
            "integrations/harbor/fixtures/tasks/file-task/environment/Dockerfile",
        ], event_name="pull_request")
        self.assertFalse(any(plan[name] for name in OUTPUT_FLAGS))
        self.assertEqual(plan["required_jobs"], ("changes", "pr-title"))

    def plan(self, *paths, event="pull_request"):
        return plan_from_paths(paths, event_name=event)

    def enabled(self, plan):
        return {name for name in OUTPUT_FLAGS if plan[name]}

    def test_documentation_and_collaboration_do_not_build_products(self):
        for path in (
            "design/24-testing.md",
            "README.md",
            "AGENTS.md",
            "./.agents/skills/rust-code-quality/SKILL.md",
            ".agents/skills/rust-code-quality/agents/openai.yaml",
            "code/any-agent/README.md",
            "code/tools/filesystem/README.md",
            "code/anywork_client/README.md",
            "docker/linux/README.md",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {"docs_policy"})
                self.assertEqual(
                    plan["required_jobs"],
                    ("changes", "docs-policy", "pr-title"),
                )

    def test_push_and_merge_queue_do_not_require_a_pr_title(self):
        for event in ("push", "merge_group"):
            self.assertEqual(
                self.plan("design/README.md", event=event)["required_jobs"],
                ("changes", "docs-policy"),
            )

    def test_release_metadata_and_scripts_do_not_build_products(self):
        for path in (
            "studio-version.txt",
            ".release-please-manifest.json",
            "release-please-config.json",
            ".github/workflows/studio-release.yml",
            ".github/workflows/studio-anywk-build.yml",
            ".github/workflows/macos-release-package.yml",
            ".github/actions/restore-studio-anywk/action.yml",
            ".github/scripts/studio-anywk-handoff.sh",
            ".github/scripts/studio-release-assets.ps1",
        ):
            with self.subTest(path=path):
                self.assertEqual(
                    self.enabled(self.plan(path)), {"release_configuration"}
                )
        plan = self.plan("studio-version.txt", "CHANGELOG.md")
        self.assertEqual(self.enabled(plan), {"release_configuration", "docs_policy"})

    def test_rust_checks_do_not_pull_in_linux_bundle_inputs(self):
        for path in (
            "code/tools/filesystem/src/lib.rs",
            "code/pl-patch/src/lib.rs",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {"rust_checks", "linux_environment"})
                self.assertIn("platform-rust-checks", plan["required_jobs"])
                self.assertNotIn("linux-inputs", plan["required_jobs"])

    def test_windows_updater_covers_installer_handoff_and_test_inputs(self):
        for path in (
            "code/anywork/windows/installer/anywork.iss",
            "code/anywork/windows/installer/Languages/ChineseSimplified.isl",
            "code/anywork/windows/runner/main.cpp",
            "code/anywork/runner_common/studio_host_lifecycle.cc",
            "code/anywork/lib/src/app/studio_host_lifecycle.dart",
            "code/anywork/rust/src/api/studio/handlers/updater.rs",
            "code/anywork/test/unit/studio_shutdown_scope_test.dart",
            "code/pl-studio-update/src/install.rs",
            "code/pl-studio-update/tests/windows_handoff.rs",
            "code/pl-studio-runtime/src/studio/runtime/updater/tests.rs",
            "code/pl-studio-runtime/tests/integration/updater_handoff.rs",
            "code/pl-studio-runtime/src/studio/runtime/lifecycle/shutdown/run.rs",
            ".github/scripts/test-windows-updater.ps1",
            ".github/scripts/studio-package-tools.ps1",
            ".github/workflows/pr-quality.yml",
        ):
            for event in ("pull_request", "push", "merge_group"):
                with self.subTest(path=path, event=event):
                    plan = self.plan(path, event=event)
                    self.assertTrue(plan["windows_updater"])
                    self.assertIn("windows-updater", plan["required_jobs"])
        installer = self.plan("code/anywork/windows/installer/anywork.iss")
        self.assertFalse(installer["linux_desktop"])
        self.assertFalse(installer["linux_native"])
        for path in (
            "design/24-testing.md",
            "code/any-agent/tests/chat_page.rs",
            "code/anywork/test/ui/example_test.dart",
            "studio-version.txt",
        ):
            with self.subTest(unrelated=path):
                self.assertFalse(self.plan(path)["windows_updater"])

    def test_rust_desktop_dependencies_require_the_replacement_suite(self):
        for path in (
            "code/any-agent/src/thread/runner.rs",
            "code/pl-model/Cargo.toml",
            "code/model-protocols/pl-model-openai/src/lib.rs",
            "code/pl-model-auth/src/chatgpt/session.rs",
            "code/pl-studio-runtime/assets/skills/office/SKILL.md",
            "code/pl-studio-runtime/assets/README.md",
        ):
            for event in ("pull_request", "push", "merge_group"):
                with self.subTest(path=path, event=event):
                    plan = self.plan(path, event=event)
                    self.assertTrue(plan["linux_desktop"])
                    self.assertFalse(plan["linux_native"])
                    self.assertIn("linux-desktop", plan["required_jobs"])
                    self.assertIn("linux-test-inputs", plan["required_jobs"])
                    self.assertTrue(plan["remote_helpers"])
                    self.assertIn("platform-rust-checks", plan["required_jobs"])

    def test_rust_tests_and_their_support_need_no_gui_or_bundled_helpers(self):
        for path in (
            "code/any-agent/tests/chat_page.rs",
            "code/any-agent/tests/support/mod.rs",
            "code/any-agent/tests/fixtures/history.json",
            "code/pl-model/tests/protocol_wire.rs",
            "code/model-protocols/pl-model-runtime/tests/http_lifecycle.rs",
            "code/pl-studio-runtime/tests/runtime_live_tool_skill.rs",
            "code/tools/filesystem/tests/mutation.rs",
            "code/tools/fixtures/downstream/tests/media_execution.rs",
            "code/anywork/rust/tests/chat.rs",
            "rustfmt.toml",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {"rust_checks", "linux_environment"})
                self.assertIn("platform-rust-checks", plan["required_jobs"])
                self.assertNotIn("linux-inputs", plan["required_jobs"])
        # Names alone do not prove that Rust excludes a module from production.
        for path in (
            "code/any-agent/Cargo.toml",
            "code/any-agent/src/chat/tests.rs",
            "code/any-agent/src/chat/tests/mod.rs",
            "code/pl-studio-runtime/src/session/mod.rs",
            "code/anywork/rust/src/api/studio/handlers/chat.rs",
        ):
            self.assertTrue(self.plan(path)["linux_desktop"])

    def test_ui_tests_and_adapter_tests_only_need_the_app_suite(self):
        for path in (
            "code/anywork/test/ui/composer_button_matrix_test.dart",
            "code/anywork/test/unit/frb_adapter/frb_timeline_adapter_test.dart",
            "code/anywork/analysis_options.yaml",
            "code/anywork/dart_test.yaml",
            "code/anywork_previews/lib/src/features/shell/previews/sidebar_previews.dart",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {"flutter_checks", "linux_environment"})
                self.assertIn("flutter-checks", plan["required_jobs"])

    def test_client_tests_are_independent_but_shared_inputs_check_the_app(self):
        for path in (
            "code/anywork_client/test/timeline_tail_test.dart",
            "code/anywork_client/analysis_options.yaml",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {"client_checks", "linux_environment"})
                # Both frontend selections are consumed by one workflow job.
                self.assertEqual(plan["required_jobs"].count("flutter-checks"), 1)
        for path in (
            "code/anywork_client/lib/studio_client.dart",
            "code/anywork_client/test/support/accounts_test_runtime.dart",
            "code/anywork_client/test/support/directory_feed.dart",
            "code/anywork_client/pubspec.yaml",
            "code/anywork_client/pubspec.lock",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {
                    "client_checks", "flutter_checks", "linux_environment",
                })
                self.assertEqual(plan["required_jobs"].count("flutter-checks"), 1)

    def test_generator_configuration_needs_tool_but_not_helpers(self):
        plan = self.plan("code/anywork/build.yaml")
        self.assertEqual(self.enabled(plan), {
            "flutter_checks", "gui_generated", "linux_inputs", "linux_environment",
        })
        self.assertIn("gui-generated", plan["required_jobs"])
        self.assertIn("linux-inputs", plan["required_jobs"])

    def test_app_sources_and_localizations_require_generated_sources(self):
        for path in (
            "code/anywork/lib/src/features/settings/accounts/view_models/account_editor_view_model.dart",
            "code/anywork/lib/src/features/settings/accounts/view_models/account_editor_view_model.g.dart",
            "code/anywork/lib/src/app/routing/app_route.dart",
            "code/anywork/lib/l10n/app_zh.arb",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), {
                    "flutter_checks", "gui_generated", "linux_inputs", "linux_environment",
                })
                self.assertIn("gui-generated", plan["required_jobs"])
                self.assertIn("linux-inputs", plan["required_jobs"])
                self.assertFalse(plan["remote_helpers"])

    def test_app_dependencies_keep_native_compilation(self):
        for path in ("code/anywork/pubspec.yaml", "code/anywork/pubspec.lock"):
            plan = self.plan(path)
            self.assertTrue(plan["flutter_checks"])
            self.assertTrue(plan["gui_generated"])
            self.assertTrue(plan["linux_desktop"])
            self.assertTrue(plan["linux_native"])
            self.assertTrue(plan["remote_helpers"])
            self.assertFalse(plan["client_checks"])
            self.assertFalse(plan["rust_checks"])

    def test_runner_changes_select_app_checks_and_linux_runner_selects_native_suites(self):
        for path, selected in (
            ("code/anywork/linux/CMakeLists.txt", {
                "linux_desktop", "linux_native", "linux_inputs", "remote_helpers",
            }),
            ("code/anywork/windows/runner/main.cpp", {"windows_updater"}),
            ("code/anywork/macos/Runner/AppDelegate.swift", set()),
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                self.assertEqual(self.enabled(plan), selected | {
                    "flutter_checks", "linux_environment",
                })
                self.assertNotIn("platform-rust-checks", plan["required_jobs"])

    def test_shared_runner_and_bridge_include_their_integration_consumers(self):
        for path in (
            "code/anywork/runner_common/window.cpp",
            "code/anywork/lib/src/app/frb_startup_host.dart",
            "code/anywork/lib/src/infrastructure/frb/api.dart",
        ):
            with self.subTest(path=path):
                plan = self.plan(path)
                for name in (
                    "flutter_checks", "linux_desktop", "linux_native",
                    "remote_helpers",
                    "linux_inputs", "linux_environment",
                ):
                    self.assertTrue(plan[name], name)
                self.assertFalse(plan["client_checks"])
                self.assertFalse(plan["rust_checks"])
        rust_bridge = self.plan("code/anywork/rust/src/api.rs")
        self.assertTrue(rust_bridge["rust_checks"])
        self.assertTrue(rust_bridge["gui_generated"])

    def test_desktop_and_native_suites_keep_distinct_scope(self):
        desktop = self.plan("code/anywork/integration_test/message_submission_test.dart")
        self.assertTrue(desktop["linux_desktop"])
        self.assertFalse(desktop["linux_native"])
        self.assertFalse(desktop["gui_generated"])
        native = self.plan("code/anywork/lib/src/app/studio_host_lifecycle.dart")
        self.assertTrue(native["linux_native"])
        self.assertFalse(native["linux_desktop"])
        self.assertTrue(native["gui_generated"])
        self.assertTrue(native["remote_helpers"])

    def test_specialized_pr_jobs_follow_the_current_diff(self):
        cases = (
            ("site/build.py", "pages-preview"),
            ("benchmarks/harbor/reports/2026/run.json", "pages-preview"),
            ("benchmarks/harbor/schema/history-report.v1.schema.json", "pages-preview"),
            ("design/assets/readme-overview.png", "pages-preview"),
            ("code/anywork/assets/icon.png", "pages-preview"),
            ("code/anywork/windows/runner/resources/app_icon.ico", "pages-preview"),
            (".github/workflows/pages.yml", "pages-preview"),
            (".github/workflows/rust-scale.yml", "rust-scale"),
            (".github/workflows/rust-scale-checks.yml", "rust-scale"),
        )
        for path, job in cases:
            with self.subTest(path=path):
                flag = job.replace("-", "_")
                pr_plan = self.plan("design/24-testing.md", path)
                self.assertTrue(pr_plan[flag])
                self.assertIn(job, pr_plan["required_jobs"])
                if job == "rust-scale":
                    self.assertIn("linux-environment", pr_plan["required_jobs"])
                for event in ("push", "merge_group"):
                    self.assertFalse(self.plan(path, event=event)[flag])
                self.assertFalse(self.plan("design/24-testing.md")[flag])

    def test_mixed_paths_union_responsibilities(self):
        paths = [
            "code/any-agent/tests/chat_page.rs",
            "code/any-agent/src/lib.rs",
            "code/anywork/test/ui/example_test.dart",
            "code/anywork_client/test/timeline_tail_test.dart",
            "design/24-testing.md",
            "studio-version.txt",
        ]
        expected = set().union(*(self.enabled(self.plan(path)) for path in paths))
        plan = self.plan(*paths)
        self.assertEqual(self.enabled(plan), expected)
        self.assertEqual(len(plan["required_jobs"]), len(set(plan["required_jobs"])))
        self.assertTrue(plan["linux_desktop"])
        self.assertFalse(plan["linux_native"])

    def test_shared_ci_fixtures_and_unknown_inputs_remain_full(self):
        for paths in (
            [],
            ["not-a-known-tree/file"],
            [".github/workflows/pr-quality.yml"],
            ["docker/linux/Dockerfile"],
            ["Cargo.lock"],
            ["code/anywork_previews/analysis_options.yaml"],
            ["code/anywork_previews/pubspec.lock"],
            ["code/anywork_previews/pubspec.yaml"],
            ["code/pl-provider-fixture/src/lib.rs"],
            ["code/pl-studio-acceptance/src/manual_gui/mod.rs"],
            ["xtask/src/test_project.rs", "design/24-testing.md"],
        ):
            with self.subTest(paths=paths):
                plan = self.plan(*paths)
                self.assertEqual(self.enabled(plan), set(OUTPUT_FLAGS) - {"pages_preview", "rust_scale"})
                self.assertEqual(plan["required_jobs"].count("flutter-checks"), 1)

    def test_output_exposes_both_frontend_selections_to_workflow(self):
        stream = StringIO()
        write_github_output(self.plan("code/anywork_client/test/query_test.dart"), stream)
        output = dict(line.split("=", 1) for line in stream.getvalue().splitlines())
        self.assertEqual(output["client_checks"], "true")
        self.assertEqual(output["flutter_checks"], "false")
        self.assertEqual(output["remote_helpers"], "false")
        self.assertIn("flutter-checks", output["required_jobs"].split(","))


class ChangedPathsTest(unittest.TestCase):
    def test_rust_production_moves_keep_the_replacement_suite(self):
        source = "code/pl-model/src/removed_session.rs"
        test = "code/pl-model/tests/session.rs"
        for before, after in ((source, test), (test, source)):
            with self.subTest(before=before, after=after):
                paths = parse_name_status(["R100", before, after])
                plan = plan_from_paths(paths, event_name="pull_request")
                self.assertTrue(plan["linux_desktop"])
                self.assertFalse(plan["linux_native"])
                self.assertIn("linux-desktop", plan["required_jobs"])

    def test_deleted_or_moved_app_source_still_requires_generation(self):
        source = "code/anywork/lib/src/features/removed_view_model.dart"
        for diff in (
            ["D", source],
            ["R100", source, "code/anywork/test/support/removed_view_model.dart"],
        ):
            with self.subTest(diff=diff):
                paths = parse_name_status(diff)
                plan = plan_from_paths(paths, event_name="pull_request")
                self.assertIn("gui-generated", plan["required_jobs"])

    def test_moves_include_source_and_destination_responsibilities(self):
        paths = parse_name_status([
            "R100", "code/any-agent/tests/old.rs", "code/anywork/integration_test/new_test.dart",
            "M", "design/24-testing.md",
        ])
        self.assertEqual(paths, [
            "code/any-agent/tests/old.rs", "code/anywork/integration_test/new_test.dart",
            "design/24-testing.md",
        ])
        plan = plan_from_paths(paths, event_name="push")
        self.assertTrue(plan["rust_checks"])
        self.assertTrue(plan["linux_desktop"])
        self.assertTrue(plan["docs_policy"])
        self.assertFalse(plan["linux_native"])

    def test_documentation_renames_and_copies_stay_light(self):
        paths = parse_name_status([
            "R100", "design/a.md", "design/b.md",
            "C060", "README.md", "code/any-agent/README.md",
        ])
        plan = plan_from_paths(paths, event_name="push")
        self.assertEqual(plan["plan"], "docs-only")
        self.assertEqual(plan["required_jobs"], ("changes", "docs-policy"))

    def test_incomplete_or_unmerged_diff_is_not_a_safe_skip(self):
        for parts in (
            ["R100", "design/a.md"],
            ["M"],
            ["U", "README.md"],
            ["X", "README.md"],
            ["", "README.md"],
            ["C100", "README.md", ""],
        ):
            with self.subTest(parts=parts):
                self.assertIsNone(parse_name_status(parts))
        self.assertEqual(
            parse_name_status(["D", "design/old.md", "A", "design/new.md"]),
            ["design/old.md", "design/new.md"],
        )
        self.assertEqual(classify_path("mystery.bin"), frozenset({"unknown"}))


if __name__ == "__main__":
    unittest.main()
