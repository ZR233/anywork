import json
from pathlib import PurePosixPath
from types import SimpleNamespace

import pytest
from conftest import rewrite_events
from harbor.agents.installed.base import NonZeroAgentExitCodeError
from harbor.models.agent.context import AgentContext
from pydantic import ValidationError

from anywork_harbor.agent import AnyworkInstalledAgent, AnyworkOptions, check_upload_tree
from anywork_harbor.errors import (
    ERROR_POLICY,
    AnywkArtifactError,
    AnywkSetupError,
    AnywkShutdownError,
)


def agent(tmp_path, **kwargs):
    return AnyworkInstalledAgent(
        logs_dir=tmp_path / "logs",
        model_name="native/model/with/slash",
        skip_model_parsing=True,
        skip_install=True,
        config_path=tmp_path / "config.toml",
        account_id="benchmark",
        **kwargs,
    )


def test_options_and_native_model_are_not_reinterpreted(tmp_path):
    for unknown in ("max_cost", "max_tokens", "soft_timeout", "permissions"):
        with pytest.raises(ValidationError):
            AnyworkOptions(
                config_path="profile.toml", account_id="fixture", skip_install=True, **{unknown: 10}
            )
    with pytest.raises(ValidationError):
        AnyworkOptions(
            config_path="profile.toml",
            account_id="fixture",
            binary_path="anywk",
            config={"models": {}},
        )
    instance = agent(tmp_path, reasoning_effort="native-custom", max_model_steps=7)
    instance.private = PurePosixPath("/tmp/private run")
    instance.native = PurePosixPath("/custom/logs/native")
    instance.task_cwd = "/workspace with spaces"
    instance.skill_dirs = ["/remote/harbor/skills", "/tmp/private run/skills/extra-000"]
    argv = instance.command_argv()
    assert argv[argv.index("--model") + 1] == "native/model/with/slash"
    assert argv[argv.index("--reasoning-effort") + 1] == "native-custom"
    assert argv[argv.index("--cwd") + 1] == "/workspace with spaces"
    assert argv[-4:] == [
        "--skill-dir",
        instance.skill_dirs[0],
        "--skill-dir",
        instance.skill_dirs[1],
    ]
    assert "--no-default-user-skills" in argv


def test_output_text_does_not_classify_errors_or_expose_secrets(tmp_path):
    instance = agent(tmp_path)
    result = SimpleNamespace(return_code=10, stdout="authentication failed", stderr="secret=token")
    error = instance._classify_exec_error("command", result)
    assert type(error) is NonZeroAgentExitCodeError
    assert instance.cli_exit_code == 10
    assert "secret" not in str(error)
    assert instance.ERROR_PATTERNS == []


def test_upload_boundary_refuses_outside_symlinks(tmp_path):
    skills = tmp_path / "skills"
    skills.mkdir()
    (skills / "outside").symlink_to(tmp_path / "outside")
    with pytest.raises(AnywkSetupError):
        check_upload_tree(skills)


def test_post_run_fills_context_once_and_detects_late_corruption(archive, tmp_path):
    instance = agent(tmp_path)
    instance.logs_dir = archive.parent
    instance.cli_exit_code = 0
    context = AgentContext()
    instance.populate_context_post_run(context)
    assert context.n_input_tokens == 140
    assert (instance.logs_dir / "trajectory.json").is_file()
    instance._validated_identity = ("wrong-run", "wrong-hash")
    with pytest.raises(AnywkArtifactError):
        instance.populate_context_post_run(AgentContext())
    diagnostics = json.loads((instance.logs_dir / "adapter.json").read_text())
    assert diagnostics["artifactValidation"] == "failed"
    instance._run_error = "ApiRateLimitError"
    context = AgentContext()
    instance.populate_context_post_run(context)
    assert context.metadata["artifactValidation"] == "failed"


@pytest.mark.parametrize(
    ("code", "defect", "expected_error", "validation"),
    [
        (13, None, AnywkShutdownError, "passed"),
        (13, "hash", AnywkArtifactError, "failed"),
        (13, "memberCut", AnywkArtifactError, "failed"),
        (13, "ledgerReceipt", AnywkArtifactError, "failed"),
        (13, "persistence", AnywkArtifactError, "partial"),
        (12, "persistence", AnywkArtifactError, "partial"),
    ],
)
async def test_nonzero_exit_validates_native_artifacts_before_classifying(
    archive, tmp_path, monkeypatch, code, defect, expected_error, validation
):
    result_path = archive / "result.json"
    result = json.loads(result_path.read_text())
    result["exitCode"] = code
    result["shutdown"]["outcome"] = "degraded"
    result["shutdown"]["resources"] = [
        {
            "resource": {
                "domain": "authentication", "ownerId": "fixture-auth",
                "agentId": None, "epoch": None, "resourceId": None,
            },
            "operation": "close",
            "status": "failed",
            "release": "released",
            "blockedBy": [],
            "issues": [{
                "code": "unclassified", "sourceCode": "fixtureFailure",
                "correlationId": None, "retryable": False, "message": "fixture shutdown failure",
            }],
            "elapsedMs": 1,
            "remainingMs": 50,
        }
    ]
    if defect == "persistence":
        result["artifacts"].update(
            status="partial", coverageReasons=[{"code": "requiredPersistence", "threadId": None}]
        )
        result["artifacts"]["requiredPersistence"][0]["status"] = "unconfirmed"
    if defect == "hash":
        result["trace"]["eventsSha256"] = "0" * 64
    if defect in ("memberCut", "ledgerReceipt"):
        events = [json.loads(line) for line in (archive / "events.jsonl").read_text().splitlines()]
        if defect == "memberCut":
            events[-1]["data"]["members"][0]["throughEffectSeq"] += 1
        else:
            events.remove(next(event for event in events if event["type"] == "inferenceFinished"))
        rewrite_events(archive, events, result)
    else:
        result_path.write_text(json.dumps(result))

    instance = agent(tmp_path)
    instance.logs_dir = archive.parent
    instance.private = PurePosixPath("/private")
    instance.launcher_id = "fixture-launch"
    instance.native = PurePosixPath("/private/native")
    instance.task_cwd = "/task"
    instance.skill_dirs = []

    async def upload(*args, **kwargs):
        pass

    async def run_cli(*args, **kwargs):
        raise instance._classify_exec_error("", SimpleNamespace(return_code=code))

    async def download(*args):
        return archive

    monkeypatch.setattr(instance, "_upload_config_text", upload)
    monkeypatch.setattr(instance, "exec_as_agent", run_cli)
    monkeypatch.setattr(instance, "_download", download)
    context = AgentContext()
    with pytest.raises(expected_error):
        await instance.run("fixture task", object(), context)
    diagnostics = json.loads((instance.logs_dir / "adapter.json").read_text())
    assert diagnostics["artifactValidation"] == validation
    assert diagnostics["rewardValid"] is False
    assert ERROR_POLICY[expected_error.__name__] == {
        "should_retry": False,
        "should_grade": True,
        "has_valid_reward": False,
    }
    if validation != "failed":
        assert diagnostics["executionOutcome"] == "completed"
        assert diagnostics["shutdownHealth"] == "degraded"
        instance.populate_context_post_run(context)
        assert context.metadata["artifactValidation"] == validation
        assert context.n_input_tokens == 140
        assert (instance.logs_dir / "trajectory.json").is_file()


async def test_skip_install_still_checks_actual_version_and_loader(tmp_path):
    instance = agent(tmp_path, version="1.2.3")

    class Environment:
        async def exec(self, **kwargs):
            return SimpleNamespace(
                return_code=0, stdout="anywk 9.9.9\n" + "a" * 64 + "  anywk\n", stderr=""
            )

    with pytest.raises(AnywkSetupError, match="版本"):
        await instance._check_binary(Environment())
