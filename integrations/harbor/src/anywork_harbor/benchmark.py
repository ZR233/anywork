"""冻结计划并顺序运行单 trial Harbor job；模型调用仅发生在显式 run。"""

import argparse
import asyncio
import json
import math
import os
import re
import shutil
import subprocess
import time
import urllib.request
from decimal import Decimal, InvalidOperation
from pathlib import Path
from urllib.parse import urlsplit
from uuid import uuid4

import tomlkit
from harbor.agents.agent_auth_resolution import parse_model_name
from harbor.job import Job
from harbor.job_plan import JobPlan
from harbor.models.job.config import DatasetConfig, JobConfig
from harbor.models.task.task import Task
from harbor.models.trial.config import TaskConfig

from .artifacts import read_json, sha256
from .costs import decimal_text, decimal_value, sum_decimal
from .errors import ERROR_POLICY
from .history_seed import catalog_identity, tree_hashes, validate_seed
from .pricing import DEFAULT_PRICING_PATH, PricingTable
from .render_profile import freeze_selection_references, load_profile, render_profile

HARBOR_COMMIT = "06d0e86a8cfbac213548e0caec533afc5d81ff31"
FULL_DATASET = "terminal-bench/terminal-bench@4.0.0"


def atomic_json(path: Path, value: dict):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    with temporary.open("w") as stream:
        json.dump(value, stream, ensure_ascii=False, sort_keys=True, indent=2, allow_nan=False)
        stream.flush()
        os.fsync(stream.fileno())
    temporary.replace(path)


def digest_object(value):
    return sha256(json.dumps(value, sort_keys=True, allow_nan=False).encode())


def install_dev_navigation(directory: Path, spec: dict):
    """Attach the same Rust tools to each arm without editing the task instructions."""
    workspace, cargo = spec.get("workspace"), spec.get("cargoManifest")
    if not (
        isinstance(workspace, str) and re.fullmatch(r"(/[a-zA-Z0-9_-]+)+", workspace)
        and isinstance(cargo, str) and re.fullmatch(r"([a-zA-Z0-9_-]+/)*Cargo\.toml", cargo)
    ):
        raise ValueError("开发基准的工作区与 Cargo 路径无效")
    environment = directory / "environment"
    (environment / "ra.toml").write_text(
        'schema_version = 1\nid = "ra"\ncommand = "rust-analyzer"\n'
        'extensions = ["rs"]\nlanguage_ids = ["rust"]\n'
        f'[initialization_options]\nlinkedProjects = ["{cargo}"]\n'
        'checkOnSave = false\ncargo.buildScripts.enable = false\nprocMacro.enable = false\n'
    )
    with (environment / "Dockerfile").open("a") as dockerfile:
        dockerfile.write(
            "\nRUN rustup component add rust-analyzer rust-src"
            f" && if [ -d {workspace}/.git/info ]; then"
            f" echo '/.anywork/' >> {workspace}/.git/info/exclude; fi\n"
            f"COPY ra.toml {workspace}/.anywork/lsp/ra.toml\n"
        )


def freeze_images(directory: Path) -> list[dict]:
    """Use Docker's own resolver; rewrite only the frozen task copy to immutable references."""
    images = []

    def resolve(reference):
        if "$" in reference:
            raise ValueError("镜像包含未冻结的构建参数，请先提供显式镜像引用")
        if "@sha256:" in reference:
            resolved = reference
        else:
            subprocess.run(["docker", "pull", "--platform", "linux/amd64", reference], check=True)
            digests = json.loads(
                subprocess.check_output(
                    ["docker", "image", "inspect", "--format", "{{json .RepoDigests}}", reference],
                    text=True,
                )
            )
            if not digests:
                raise ValueError("镜像缺少可复现的仓库摘要")
            resolved = min(digests)
        images.append({"source": reference, "resolved": resolved})
        return resolved

    config_path = directory / "task.toml"
    config = tomlkit.parse(config_path.read_text())
    image = config.get("environment", {}).get("docker_image")
    if image:
        config["environment"]["docker_image"] = resolve(image)
        config_path.write_text(tomlkit.dumps(config))
        return images
    dockerfile = directory / "environment/Dockerfile"
    if not dockerfile.is_file():
        raise ValueError("本地评测要求单 Dockerfile 或显式 docker_image")
    aliases = set()
    lines = []
    for line in dockerfile.read_text().splitlines(keepends=True):
        match = re.match(r"^(FROM\s+(?:--platform=\S+\s+)?)(\S+)(.*)$", line, re.IGNORECASE)
        if match:
            reference = match[2]
            if reference.lower() not in aliases and reference.lower() != "scratch":
                line = (
                    match[1] + resolve(reference) + match[3] + ("\n" if line.endswith("\n") else "")
                )
            alias = re.search(r"\sAS\s+(\S+)", match[3], re.IGNORECASE)
            if alias:
                aliases.add(alias[1].lower())
        lines.append(line)
    if not images:
        raise ValueError("任务未声明可核对的基础镜像")
    dockerfile.write_text("".join(lines))
    return images


def install_release(version: str, destination: Path) -> Path:
    import re

    if not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version):
        raise ValueError("release 必须是固定稳定版本号")
    name = f"anywork-{version}-linux-x86_64.deb"
    base = f"https://github.com/ZR233/anywork/releases/download/v{version}"
    destination.mkdir(parents=True, exist_ok=False)
    archive = destination / name
    urllib.request.urlretrieve(f"{base}/{name}", archive)
    with urllib.request.urlopen(f"{base}/{name}.sha256") as response:
        sidecar = response.read().decode()
    if sidecar != f"{sha256(archive.read_bytes())}  {name}\n":
        raise ValueError("发布包 sidecar 校验失败")
    subprocess.run(
        ["dpkg-deb", "--extract", str(archive), str(destination / "package")], check=True
    )
    binary = destination / "package/opt/anywork/bin/anywk"
    if not binary.is_file() or binary.is_symlink():
        raise ValueError("固定桌面包未包含 anywk 资源；不能退回其他版本")
    return binary


def binary_identity(binary: Path, build_info: Path | None = None) -> dict:
    version = subprocess.check_output([str(binary), "--version"], text=True).strip()
    if not version.startswith("anywk "):
        raise ValueError("不是 anywk 二进制")
    info = (
        read_json(build_info)
        if build_info
        else {
            "version": version.removeprefix("anywk "),
            "gitCommit": None,
            "target": "unknown",
            "buildEnvironment": "local",
        }
    )
    if info["version"] != version.removeprefix("anywk "):
        raise ValueError("二进制与构建声明版本不一致")
    digest = sha256(binary.read_bytes())
    if info.get("binarySha256", digest) != digest:
        raise ValueError("二进制与构建声明摘要不一致")
    return {**info, "binarySha256": digest}


async def dataset_tasks(manifest: dict) -> list[TaskConfig]:
    """Resolve the pinned package versions before applying any local subset."""
    suite = manifest["suite"]
    selection = manifest.get("selection")
    if suite == "full":
        if manifest.get("dataset") != FULL_DATASET or selection != "all":
            raise ValueError(f"完整基准必须选择 {FULL_DATASET} 全部任务")
        name, version = FULL_DATASET.rsplit("@", 1)
        configs = await DatasetConfig(name=name, version=version).get_task_configs()
        return sorted(configs, key=lambda config: str(config.get_task_id()))

    if suite != "dev" or not isinstance(selection, dict) or not selection:
        raise ValueError("开发基准必须固定任务全名与包摘要")
    configs = []
    for task_name, spec in selection.items():
        if not (
            isinstance(spec, dict)
            and re.fullmatch(r"[\w.-]+/[\w.-]+", task_name)
            and isinstance(spec.get("dataset"), str)
            and isinstance(spec.get("ref"), str)
            and re.fullmatch(r"[\w.-]+/[\w.-]+@(?:v?\d[\w.-]*|sha256:[0-9a-f]{64})", spec["dataset"])
            and re.fullmatch(r"sha256:[0-9a-f]{64}", spec["ref"])
        ):
            raise ValueError("开发基准必须固定数据集版本、任务全名与包摘要")
        name, version = spec["dataset"].rsplit("@", 1)
        resolved = await DatasetConfig(
            name=name, version=version, task_names=[task_name]
        ).get_task_configs()
        if len(resolved) != 1 or (resolved[0].name, resolved[0].ref) != (task_name, spec["ref"]):
            raise ValueError("开发基准解析到的任务或包摘要与清单不一致")
        configs.extend(resolved)
    return configs


async def resolve_task_sources(configs, suite, requested_task_ids):
    if suite == "smoke":
        return [(i, config, config.get_local_path()) for i, config in enumerate(configs)]
    # Retain canonical indices while downloading only the requested packages.
    selected = [
        (i, config)
        for i, config in enumerate(configs)
        if not requested_task_ids or config.get_task_id().get_name() in requested_task_ids
    ]
    downloads = await JobPlan.cache_tasks([config for _, config in selected])
    return [(i, config, downloads[config.get_task_id()].path) for i, config in selected]


async def prepare(args) -> Path:
    suite = args.suite
    variants = args.variants or {"smoke": ["B"], "dev": ["S", "B"], "full": ["A", "B", "C", "D"]}[suite]
    needs_anywork = any(variant != "A" for variant in variants)
    direct_requested = bool(
        getattr(args, "direct", False)
        or getattr(args, "provider", None)
        or getattr(args, "base_url", None)
        or getattr(args, "api_key_env", None)
        or getattr(args, "api", None)
    )
    if direct_requested and (args.base_config is not None or args.account is not None):
        raise ValueError("直连参数模式与 --base-config / --account 互斥")
    if needs_anywork:
        if args.release is None and args.binary is None:
            raise ValueError("包含 Anywork 评测组时必须提供 --binary 或 --release")
        if direct_requested:
            if any(variant in ("C", "D") for variant in variants):
                raise ValueError("直连模式为单模型临时账号，仅支持 A / B / S 组；C / D 组需使用 --base-config")
            provider = getattr(args, "provider", None) or "openai-compatible"
            if provider == "openai-compatible" and not getattr(args, "base_url", None):
                raise ValueError("openai-compatible 直连模式必须提供 --base-url")
            if getattr(args, "api", None) is not None and provider != "openai-compatible":
                raise ValueError("--api 仅用于 openai-compatible 直连模式")
        else:
            if args.base_config is None or not args.account:
                raise ValueError("配置模式必须同时提供 --base-config 与 --account")
    if "A" in variants and not args.baseline_version:
        raise ValueError("外部基线必须固定 baseline-version")
    codex_auth_file = getattr(args, "codex_auth_file", None)
    if codex_auth_file is not None:
        codex_auth_file = codex_auth_file.expanduser().resolve()
        if not codex_auth_file.is_file():
            raise ValueError(f"指定的 codex auth.json 不存在：{codex_auth_file}")

    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)

    identity = None
    binary_path = None
    if needs_anywork:
        if args.release:
            binary = install_release(args.release, output / "release")
            build_info = binary.parent / "build-info.json"
        else:
            binary = args.binary.resolve()
            build_info = args.build_info or (
                binary.parent / "build-info.json"
                if (binary.parent / "build-info.json").is_file()
                else None
            )
        identity = binary_identity(binary, build_info)
        if args.release and identity["gitCommit"] is None:
            raise ValueError("发布构件必须具有真实构建提交")
        shutil.copy2(binary, output / "anywk")
        binary_path = str(output / "anywk")

    connection_mode = (
        "baseline" if not needs_anywork else ("direct" if direct_requested else "profile")
    )
    base = None
    if connection_mode == "profile":
        base = load_profile(args.base_config)
        if base.get("skills", {}).get("external_dirs"):
            raise ValueError("冻结评测请使用 --skill-dir 上传来源，并清空未冻结的容器 external_dirs")
        for name in args.env_name:
            if name not in {
                account.get("bearer_token_env") for account in base["models"]["accounts"].values()
            }:
                raise ValueError("env-name 必须引用原生账号声明的凭据变量")

    _, native_model = parse_model_name(args.model, skip_model_parsing=args.skip_model_parsing)
    env_names = list(dict.fromkeys([*args.env_name, *([args.api_key_env] if getattr(args, "api_key_env", None) else [])]))

    pricing_file = getattr(args, "pricing_file", None)
    pricing_source = pricing_file or DEFAULT_PRICING_PATH
    pricing_path = None
    if pricing_file is not None or pricing_source.is_file():
        pricing_path = output / "reference-rates.json"
        shutil.copyfile(pricing_source, pricing_path)
    pricing_table = PricingTable.from_file(pricing_path) if pricing_path else None

    manifest = read_json(args.task_manifest)
    effort = args.effort or manifest.get("effort")
    reward_keys = manifest.get("rewardKeys", [])
    if len(reward_keys) > 1 and args.reward_key is None:
        raise ValueError("多个奖励键时必须显式选择 --reward-key")
    if reward_keys and args.reward_key is not None and args.reward_key not in reward_keys:
        raise ValueError("所选奖励键不在任务清单中")
    if manifest["suite"] != suite:
        raise ValueError("任务 manifest 与 suite 不一致")
    if suite == "smoke":
        configs = [
            TaskConfig(path=(args.task_manifest.parent / task["path"]).resolve())
            for task in manifest["tasks"]
        ]
    else:
        configs = await dataset_tasks(manifest)
    requested_task_ids = list(dict.fromkeys(getattr(args, "task_id", []) or []))
    task_selection = "subset" if requested_task_ids else "canonical"
    tasks = []
    for index, config, source in await resolve_task_sources(configs, suite, requested_task_ids):
        task = Task(source)
        if requested_task_ids and task.name not in requested_task_ids:
            continue
        destination = output / "tasks" / f"{index:04}"
        before = tree_hashes(source)
        shutil.copytree(source, destination)
        if suite == "smoke":
            if args.fixture_binary is None:
                raise ValueError("离线 smoke 必须提供 --fixture-binary")
            shutil.copy2(args.fixture_binary, destination / "environment/pl-provider-fixture")
        if suite == "dev":
            install_dev_navigation(destination, manifest["selection"][config.name])
        image_inputs = freeze_images(destination)
        frozen_files = tree_hashes(destination)
        task_config = Task(destination).config.model_dump(mode="json")
        tasks.append(
            {
                "id": task.name,
                "source": config.model_dump(mode="json"),
                "dataset": manifest["selection"][config.name]["dataset"]
                if suite == "dev" else manifest.get("dataset"),
                "path": str(destination),
                "files": frozen_files,
                "sourceContentHash": digest_object(before),
                "contentHash": digest_object(frozen_files),
                "taskConfig": task_config,
                "images": image_inputs,
                "agentTimeoutSec": task.config.agent.timeout_sec,
            }
        )
    if requested_task_ids:
        found = {task["id"] for task in tasks}
        missing_ids = [tid for tid in requested_task_ids if tid not in found]
        if missing_ids:
            raise ValueError(f"指定的 --task-id 不在当前 suite 中：{', '.join(missing_ids)}")
    if not tasks or len({task["id"] for task in tasks}) != len(tasks):
        raise ValueError("任务为空或身份重复")
    if "D" in variants and (identity is None or identity["gitCommit"] is None):
        raise ValueError("D 组必须提供具有真实提交的二进制构建声明")
    if "D" in variants and args.history_seed is None:
        raise ValueError("D 组必须提供专用开发集冻结种子")
    automatic_children = (
        suite == "dev" and base is not None and base.get("delegation", {}).get("mode") == "automatic"
    )
    if base is not None and pricing_table and (automatic_children or set(variants) & {"C", "D"}):
        freeze_selection_references(base, pricing_table)
    profiles = {}
    skills = []
    for index, source in enumerate(args.skill_dir):
        frozen = output / "skills" / f"{index:03}"
        hashes = tree_hashes(source)
        shutil.copytree(source, frozen)
        skills.append({"path": str(frozen), "files": hashes})
    if connection_mode == "profile" and base is not None:
        for variant in variants:
            if variant != "A":
                profile = render_profile(
                    base, "B" if variant == "S" else variant, args.account, native_model, effort
                )
                if automatic_children and variant in ("B", "S"):
                    profile["delegation"]["mode"] = "automatic"
                profile_path = output / f"profile-{variant}.toml"
                profile_path.write_text(tomlkit.dumps(profile))
                profiles[variant] = {
                    "path": str(profile_path),
                    "sha256": sha256(profile_path.read_bytes()),
                }
    seed_hash = None
    if args.history_seed:
        seed = validate_seed(
            args.history_seed,
            config=Path(profiles["D"]["path"]) if "D" in profiles else args.base_config,
            expected_version=identity["version"],
            expected_commit=identity["gitCommit"],
            excluded_tasks=[task["id"] for task in tasks],
        )
        seed_hash = seed["seedHash"]
        shutil.copytree(args.history_seed, output / "history-seed")
    if not math.isfinite(args.pass_threshold):
        raise ValueError("奖励阈值必须是有限数值")
    attempts = args.attempts or manifest.get("attempts", 1)
    if type(attempts) is not int or attempts <= 0:
        raise ValueError("任务清单的 attempts 必须是正整数")
    slots = [
        {
            "slotId": str(uuid4()),
            "taskId": task["id"],
            "variant": variant,
            "repeat": repeat,
            "replacementParentId": None,
        }
        for task in tasks
        for repeat in range(1, attempts + 1)
        for variant in variants
    ]
    package = Path(__file__).resolve().parents[2]
    lock = package / "uv.lock"
    plan = {
        "schemaVersion": 1,
        "planId": str(uuid4()),
        "suite": suite,
        "taskSelection": task_selection,
        "connectionMode": connection_mode,
        "binary": identity,
        "binaryPath": binary_path,
        "harborCommit": HARBOR_COMMIT,
        "lockHash": sha256(lock.read_bytes()) if lock.exists() else args.lock_hash,
        "adapterSourceHash": adapter_source_hash(),
        "dataset": " + ".join(dict.fromkeys(t["dataset"] for t in tasks if t["dataset"])) or None,
        "taskManifestHash": sha256(args.task_manifest.read_bytes()),
        "tasks": tasks,
        "profiles": profiles,
        "automaticChildren": automatic_children,
        "catalogHash": catalog_identity(base) if base is not None else None,
        "pricingHash": digest_object(
            {key: account["catalog"] for key, account in base["models"]["accounts"].items()}
        )
        if base is not None
        else None,
        "pricingTableVersion": pricing_table.version if pricing_table is not None else None,
        "pricingFile": str(pricing_path) if pricing_path else None,
        "pricingFileSha256": sha256(pricing_path.read_bytes()) if pricing_path else None,
        "variants": variants,
        "model": args.model,
        "nativeModel": native_model,
        "skipModelParsing": args.skip_model_parsing,
        "accountId": args.account,
        "directProvider": getattr(args, "provider", None),
        "directBaseUrl": getattr(args, "base_url", None),
        "directApiKeyEnv": getattr(args, "api_key_env", None),
        "directApi": getattr(args, "api", None),
        "codexAuthFile": str(codex_auth_file) if codex_auth_file is not None else None,
        "effort": effort,
        "mode": args.mode,
        "maxModelSteps": args.max_model_steps,
        "maxInferences": args.max_inferences,
        "maxOutputTokens": args.max_output_tokens,
        "baselineAgent": args.baseline_agent,
        "baselineVersion": args.baseline_version,
        "historySeedHash": seed_hash,
        "historySeedDir": str(output / "history-seed") if seed_hash else None,
        "envNames": env_names,
        "skills": skills,
        "attempts": attempts,
        "slots": slots,
        "rewardKey": args.reward_key or (reward_keys[0] if len(reward_keys) == 1 else "reward"),
        "rewardKeyExplicit": args.reward_key is not None or len(reward_keys) == 1,
        "passThreshold": args.pass_threshold,
        "costStopUsd": decimal_text(decimal_value(str(args.cost_stop_usd))),
        "costStopBasis": getattr(args, "cost_stop_basis", "standard"),
        "concurrency": 1,
        "retry": 0,
    }
    if not plan["lockHash"]:
        raise ValueError("安装包运行时须提供 --lock-hash")
    plan["hash"] = digest_object(plan)
    atomic_json(output / "plan.json", plan)
    return output / "plan.json"


def validate_plan(path: Path) -> dict:
    plan = read_json(path)
    digest = plan.pop("hash")
    if digest_object(plan) != digest or plan["schemaVersion"] != 1:
        raise ValueError("计划摘要不匹配")
    plan["hash"] = digest
    if (
        plan.get("binaryPath") is not None
        and sha256(Path(plan["binaryPath"]).read_bytes()) != plan["binary"]["binarySha256"]
    ):
        raise ValueError("二进制已改变")
    if plan["harborCommit"] != HARBOR_COMMIT:
        raise ValueError("Harbor 身份已改变")
    if plan["adapterSourceHash"] != adapter_source_hash():
        raise ValueError("适配器源码已改变，必须重新冻结计划")
    if plan.get("pricingFile"):
        PricingTable.from_plan(plan)
    for profile in plan["profiles"].values():
        if sha256(Path(profile["path"]).read_bytes()) != profile["sha256"]:
            raise ValueError("原生配置已改变")
    for task in plan["tasks"]:
        if tree_hashes(Path(task["path"])) != task["files"]:
            raise ValueError("冻结任务已改变")
    for skill in plan["skills"]:
        if tree_hashes(Path(skill["path"])) != skill["files"]:
            raise ValueError("冻结技能已改变")
    return plan


def adapter_source_hash():
    root = Path(__file__).parent
    return digest_object(
        {
            path.relative_to(root).as_posix(): sha256(path.read_bytes())
            for path in sorted(root.rglob("*"))
            if path.is_file() and "__pycache__" not in path.parts and path.suffix in (".py", ".sh")
        }
    )


def job_config(plan, slot, output: Path, job_name: str) -> JobConfig:
    task = next(task for task in plan["tasks"] if task["id"] == slot["taskId"])
    env = {}
    for name in plan["envNames"]:
        if not os.environ.get(name):
            raise ValueError(f"缺少显式注入的凭据环境变量：{name}")
        env[name] = f"${{{name}}}"
    if slot["variant"] == "A":
        baseline_env = dict(env)
        if plan.get("directBaseUrl") and "OPENAI_BASE_URL" not in baseline_env:
            baseline_env["OPENAI_BASE_URL"] = plan["directBaseUrl"]
        api_key_env = plan.get("directApiKeyEnv")
        if api_key_env and "OPENAI_API_KEY" not in baseline_env:
            if not os.environ.get(api_key_env):
                raise ValueError(f"缺少显式注入的凭据环境变量：{api_key_env}")
            baseline_env["OPENAI_API_KEY"] = f"${{{api_key_env}}}"
        if plan.get("codexAuthFile"):
            auth_path = Path(plan["codexAuthFile"])
            if not auth_path.is_file():
                raise ValueError(f"Codex auth.json 不存在：{auth_path}")
            baseline_env["CODEX_AUTH_JSON_PATH"] = str(auth_path)
            baseline_env["CODEX_FORCE_AUTH_JSON"] = "1"
        agent = {
            "name": plan["baselineAgent"],
            "model_name": plan["model"],
            "env": baseline_env,
            "kwargs": {"version": plan["baselineVersion"]},
        }
        if plan["effort"]:
            agent["kwargs"]["reasoning_effort"] = plan["effort"]
    else:
        is_direct = plan.get("connectionMode") == "direct"
        kwargs = {
            "binary_path": plan["binaryPath"],
            "mode": plan["mode"],
            "max_model_steps": plan["maxModelSteps"],
            "no_subagents": slot["variant"] == "S",
            "max_inferences": plan.get("maxInferences"),
            "max_output_tokens": plan.get("maxOutputTokens"),
            "reasoning_effort": plan["effort"],
            "no_default_user_skills": True,
            "extra_skill_dirs": [skill["path"] for skill in plan["skills"]],
        }
        if is_direct:
            kwargs.update(
                direct=True,
                direct_provider=plan.get("directProvider"),
                direct_base_url=plan.get("directBaseUrl"),
                direct_api_key_env=plan.get("directApiKeyEnv"),
                direct_api=plan.get("directApi"),
            )
        else:
            kwargs.update(
                config_path=plan["profiles"][slot["variant"]]["path"],
                account_id=plan["accountId"],
            )
            if slot["variant"] == "D":
                kwargs["history_seed_dir"] = plan["historySeedDir"]
                kwargs["expected_git_commit"] = plan["binary"]["gitCommit"]
        agent = {
            "import_path": "anywork_harbor.agent:AnyworkInstalledAgent",
            "model_name": plan["model"],
            "skip_model_parsing": plan["skipModelParsing"],
            "env": env,
            "kwargs": kwargs,
        }
    if plan["suite"] == "dev":
        endpoints = [plan.get("directBaseUrl")]
        if slot["variant"] in plan["profiles"]:
            profile = load_profile(Path(plan["profiles"][slot["variant"]]["path"]))
            endpoints = [account.get("base_url") for account in profile["models"]["accounts"].values()]
        hosts = {host for url in endpoints if url and (host := urlsplit(url).hostname)}
        if hosts:
            agent["extra_allowed_hosts"] = sorted(hosts)
    return JobConfig.model_validate(
        {
            "job_name": job_name,
            "jobs_dir": str(output / "jobs"),
            "n_attempts": 1,
            "n_concurrent_trials": 1,
            "retry": {"max_retries": 0},
            "override_error_policy": ERROR_POLICY,
            "agents": [agent],
            "tasks": [{"path": task["path"]}],
            "environment": {"type": "docker"},
        }
    )


def trial_budget_seconds(task: dict) -> float:
    config = task["taskConfig"]
    # 包含 environment/setup/verifier 与清理上传余量；agent 不是唯一计时器。
    return (
        config["environment"]["build_timeout_sec"]
        + 360
        + task["agentTimeoutSec"]
        + config["verifier"]["timeout_sec"]
        + 180
    )


async def run_plan(args):
    import fcntl

    from .summarize import read_trial

    plan = validate_plan(args.plan)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with (output / "launcher.lock").open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        state_path = output / "checkpoint.json"
        if state_path.exists():
            state = read_json(state_path)
            if state["planHash"] != plan["hash"]:
                raise ValueError("输出目录属于另一冻结计划")
        else:
            state = {
                "planHash": plan["hash"],
                "launcherRunId": str(uuid4()),
                "slots": {},
                "stopReason": None,
            }
            atomic_json(output / "plan.json", plan)
        threshold = args.cost_stop_usd if args.cost_stop_usd is not None else plan["costStopUsd"]
        if decimal_value(str(threshold)) != decimal_value(str(plan["costStopUsd"])):
            raise ValueError("费用停止阈值属于冻结计划，修改须 prepare 新计划")
        if any(value["status"] == "started" for value in state["slots"].values()):
            state["stopReason"] = "interruptedTrialRequiresCleanupAndCostReconciliation"
            for value in state["slots"].values():
                if value["status"] == "started":
                    value.update(status="interrupted", costComplete=False, costUsd=None)
            atomic_json(state_path, state)
            return
        cost_basis = plan.get("costStopBasis", "standard")
        started = time.monotonic()
        for slot in plan["slots"]:
            if slot["slotId"] in state["slots"]:
                continue
            records = list(state["slots"].values())
            if cost_basis == "reference":
                cost_missing = any(r.get("referenceCostUsd") is None for r in records)
                total_spent = sum_decimal(r["referenceCostUsd"] for r in records) if not cost_missing else None
            else:
                cost_missing = any(not r.get("costComplete") for r in records)
                total_spent = sum_decimal(r["costUsd"] for r in records) if not cost_missing else None
            if cost_missing or any(
                not r.get("cleanupClean", True)
                or r.get("artifactValidation") == "failed"
                or r.get("nativeExitCode") in (12, 13)
                or any(
                    error in ("AnywkArtifactError", "AnywkShutdownError")
                    for error in r.get("exceptionTypes", [])
                )
                for r in records
            ):
                state["stopReason"] = "unknownCostOrUncleanInfrastructure"
                break
            if total_spent is not None and total_spent >= decimal_value(str(threshold)):
                state["stopReason"] = "costStopReached"
                break
            task = next(t for t in plan["tasks"] if t["id"] == slot["taskId"])
            if args.wall_budget_sec is not None and (
                time.monotonic() - started + trial_budget_seconds(task) > args.wall_budget_sec
            ):
                state["stopReason"] = "insufficientWallBudgetForNextTrial"
                break
            attempt_id = str(uuid4())
            job_name = f"anywk-{attempt_id}"
            record = {
                **slot,
                "attemptId": attempt_id,
                "status": "started",
                "runId": None,
                "launcherRunId": state["launcherRunId"],
                "jobName": job_name,
            }
            state["slots"][slot["slotId"]] = record
            atomic_json(state_path, state)  # 在 Harbor admission 之前保存，崩溃不能隐式重跑。
            config = job_config(plan, slot, output, job_name)
            try:
                job = await Job.create(config)
                await job.run()
            except (OSError, RuntimeError, ValueError) as error:
                record["launcherError"] = type(error).__name__
            results = list((output / "jobs" / job_name).glob("*/result.json"))
            if len(results) == 1:
                record.update(read_trial(results[0], plan, slot))
            else:
                record.update(
                    costComplete=False,
                    costUsd=None,
                    cleanupClean=False,
                    artifactValidation="failed",
                    invalidReason="missingTrialResult",
                )
            record["status"] = "terminal"
            atomic_json(state_path, state)
        atomic_json(state_path, state)


def positive_count(value):
    parsed = int(value)
    if parsed <= 0:
        raise argparse.ArgumentTypeError("必须为正整数")
    return parsed


def positive(value):
    parsed = float(value)
    if not math.isfinite(parsed) or parsed <= 0:
        raise argparse.ArgumentTypeError("必须是有限正数")
    return parsed


def positive_cost(value):
    try:
        amount = Decimal(value)
        if not amount.is_finite():
            raise ValueError("费用停止阈值必须是有限数值")
    except (ValueError, InvalidOperation) as error:
        raise argparse.ArgumentTypeError(str(error)) from error
    if amount <= 0:
        raise argparse.ArgumentTypeError("费用停止阈值必须大于零")
    return decimal_text(amount)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    prep = sub.add_parser("prepare", help="冻结输入；不调用模型")
    source = prep.add_mutually_exclusive_group(required=False)
    source.add_argument("--binary", type=Path)
    source.add_argument("--release")
    prep.add_argument("--build-info", type=Path)
    prep.add_argument("--fixture-binary", type=Path)
    prep.add_argument("--skill-dir", type=Path, action="append", default=[])
    prep.add_argument("--base-config", type=Path)
    prep.add_argument("--direct", action="store_true", help="使用 anywk --no-user-config 直连参数模式")
    prep.add_argument("--provider", help="直连供应商模板 ID（如 openai、deepseek、openai-compatible）")
    prep.add_argument("--base-url", help="直连地址；A 组 Codex 同时映射为 OPENAI_BASE_URL")
    prep.add_argument("--api-key-env", help="直连凭据环境变量名（只记录变量名，不保存密钥）")
    prep.add_argument("--api", choices=["chat-completions", "responses"], help="openai-compatible 线协议")
    prep.add_argument("--codex-auth-file", type=Path, help="A 组 Codex 复用的本机 auth.json 路径")
    prep.add_argument("--suite", choices=["smoke", "dev", "full"], required=True)
    prep.add_argument("--task-manifest", type=Path, required=True)
    prep.add_argument("--task-id", action="append", default=[], help="仅挑选指定任务 ID 子集（可重复）")
    prep.add_argument("--account")
    prep.add_argument("--model", required=True)
    prep.add_argument("--skip-model-parsing", action="store_true")
    prep.add_argument("--effort")
    prep.add_argument("--mode", default="mode.auto")
    prep.add_argument("--max-model-steps", type=int)
    prep.add_argument("--max-inferences", type=positive_count)
    prep.add_argument("--max-output-tokens", type=positive_count)
    prep.add_argument("--variants", nargs="+", choices=list("ABCDS"))
    prep.add_argument("--attempts", type=int)
    prep.add_argument("--baseline-agent", default="codex")
    prep.add_argument("--baseline-version")
    prep.add_argument("--history-seed", type=Path)
    prep.add_argument("--env-name", action="append", default=[])
    prep.add_argument("--lock-hash")
    prep.add_argument("--reward-key")
    prep.add_argument("--pass-threshold", type=float, default=1.0)
    prep.add_argument("--cost-stop-usd", type=positive_cost, required=True)
    prep.add_argument(
        "--cost-stop-basis",
        choices=["standard", "reference"],
        default="standard",
        help="停机预算口径：standard（原生标准账单）或 reference（参考单价表估算）",
    )
    prep.add_argument("--pricing-file", type=Path, help="可选参考单价表 JSON 路径")
    prep.add_argument("--output", type=Path, required=True)
    run = sub.add_parser("run", help="按计划显式调用 Harbor")
    run.add_argument("--plan", type=Path, required=True)
    run.add_argument("--output", type=Path, required=True)
    run.add_argument("--cost-stop-usd", type=positive_cost)
    run.add_argument("--wall-budget-sec", type=positive)
    args = parser.parse_args(argv)
    if args.command == "prepare":
        for name in ("attempts", "max_model_steps"):
            if getattr(args, name) is not None and getattr(args, name) <= 0:
                parser.error(f"{name} 必须为正整数")
        print(asyncio.run(prepare(args)))
    else:
        asyncio.run(run_plan(args))
    return 0
