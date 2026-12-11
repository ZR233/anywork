"""当前原生归档的只读验证边界（run/events v4，result v5）。"""

import hashlib
import json
import re
from dataclasses import dataclass
from importlib.resources import files
from pathlib import Path, PurePosixPath
from uuid import UUID

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

from .errors import AnywkArtifactError


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def decode_json(data: bytes | str) -> dict:
    def pairs(items):
        result = {}
        for key, value in items:
            if key in result:
                raise ValueError("JSON 存在重复字段")
            result[key] = value
        return result

    value = json.loads(
        data,
        object_pairs_hook=pairs,
        parse_constant=lambda _: (_ for _ in ()).throw(ValueError("非有限数值")),
    )
    if not isinstance(value, dict):
        raise TypeError("JSON 顶层必须是对象")
    return value


def read_json(path: Path) -> dict:
    return decode_json(path.read_bytes())


def safe_file(root: Path, relative: str) -> Path:
    path = PurePosixPath(relative)
    if path.is_absolute() or not path.parts or any(p in ("..", ".") for p in path.parts):
        raise ValueError("归档引用越界")
    current = root
    for part in path.parts:
        current = current / part
        if current.is_symlink():
            raise ValueError("归档不接受符号链接")
    if not current.is_file():
        raise ValueError(f"归档缺少文件：{relative}")
    return current


def verified_blob(root: Path, reference: dict) -> Path:
    path = safe_file(root, reference["path"])
    length = 0
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            length += len(chunk)
            digest.update(chunk)
    actual = digest.hexdigest()
    if (
        length != reference["byteLength"]
        or actual != reference["sha256"]
        or reference["path"] != f"contents/{actual}.bin"
    ):
        raise ValueError(f"内容长度或摘要不一致：{reference['path']}")
    return path


def iter_manifest(root: Path, reference: dict):
    path = verified_blob(root, reference)
    with path.open("rb") as stream:
        for line_number, line in enumerate(stream, 1):
            if not line.endswith(b"\n") or not line.strip():
                raise ValueError(f"内容 manifest 第 {line_number} 行未完成或为空")
            yield decode_json(line.decode("utf-8"))


def _validators() -> dict:
    # 构建时直接打包 canonical schema，不维护另一份协议。
    directory = files("_anywork_run_export_schema")

    def load(version, name):
        return json.loads(directory.joinpath(version, f"{name}.schema.json").read_text())

    schemas = {name: load("v5", name) for name in ("run", "result")}
    schemas.update({name: load("v4", name) for name in ("events", "native")})
    # Shared v4 definitions are resolved by reference only, never as active result/run schemas.
    resources = [*schemas.values(), load("v4", "run"), load("v4", "result")]
    registry = Registry().with_resources(
        (schema["$id"], Resource.from_contents(schema)) for schema in resources
    )
    return {
        name: Draft202012Validator(schema, registry=registry, format_checker=FormatChecker())
        for name, schema in schemas.items()
    }


def validate_billing_policy(policy: dict) -> None:
    # 配置与冻结上下文共用 Rust BillingPolicy；直接复用正式 Schema，避免第二套结构。
    validator = _validators()["native"]
    schema = {"$ref": str(validator.schema["$id"]) + "#/$defs/BillingPolicy"}
    if not validator.evolve(schema=schema).is_valid(policy):
        raise ValueError("billing_policy 不符合当前原生 BillingPolicy 结构")


@dataclass(frozen=True)
class CompletionOriginal:
    payload: dict
    contents: dict[str, dict]


@dataclass(frozen=True)
class RunArtifacts:
    directory: Path
    manifest: dict
    result: dict | None
    events: list[dict]
    complete: bool
    originals: dict[int, CompletionOriginal]

    def content(self, reference: dict) -> bytes:
        return verified_blob(self.directory, reference).read_bytes()


def _pointer_value(document: dict, pointer: str):
    value = document
    for token in pointer.split("/")[1:]:
        key = token.replace("~1", "/").replace("~0", "~")
        if isinstance(value, dict) and key in value:
            value = value[key]
        elif (
            isinstance(value, list)
            and re.fullmatch(r"0|[1-9][0-9]*", key)
            and int(key) < len(value)
        ):
            value = value[int(key)]
        else:
            raise ValueError("内容 manifest 指针没有对应的原件位置")
    return value


def _read_completion(root: Path, data: dict, row_validator, resource_validator):
    payload_ref, manifest_ref = data["payload"], data["contentsManifest"]
    if (payload_ref["mediaType"], payload_ref["encoding"]) != ("application/json", "utf-8"):
        raise ValueError("完成原件必须是 UTF-8 JSON")
    if (manifest_ref["mediaType"], manifest_ref["encoding"]) != (
        "application/x-ndjson",
        "utf-8",
    ):
        raise ValueError("内容 manifest 必须是 UTF-8 NDJSON")
    payload = decode_json(verified_blob(root, payload_ref).read_text(encoding="utf-8"))
    if (
        data["header"]["event"]["payloadSchema"] != "anywork.event/3"
        or payload.get("contract") != "anywork.event/3"
    ):
        raise ValueError("完成原件必须使用 canonical History anywork.event/3")

    contents = {}
    for entry in iter_manifest(root, manifest_ref):
        if not row_validator.is_valid(entry):
            raise ValueError("内容 manifest 行不符合 ExportedContentV4 schema")
        pointer, reference = entry["jsonPointer"], entry["resourceRef"]
        original = _pointer_value(payload, pointer)
        # Media type is presentation metadata, not the identity of the material.
        if (
            pointer in contents
            or not resource_validator.is_valid(original)
            or original["resourceId"] != reference["resourceId"]
            or original["bytes"] != reference["bytes"]
            or reference["bytes"] != entry["byteLength"]
        ):
            raise ValueError("内容 manifest 与同事件原件的资源身份或长度不一致")
        verified_blob(root, entry)
        contents[pointer] = entry
    return CompletionOriginal(payload, contents)


def read_and_validate_run_artifacts(
    local_dir: Path, *, require_success: bool = True, expected_exit: int | None = None
) -> RunArtifacts:
    try:
        return _validate(Path(local_dir), require_success, expected_exit)
    except AnywkArtifactError:
        raise
    except (OSError, ValueError, KeyError, TypeError, AssertionError) as error:
        raise AnywkArtifactError(f"原生产物验证失败：{error}") from error


def _validate(root: Path, success: bool, expected_exit: int | None) -> RunArtifacts:
    success = success or expected_exit == 0
    if root.is_symlink() or not root.is_dir():
        raise ValueError("归档根目录无效")
    validators = _validators()
    event_validator = validators["events"]
    event_schema = event_validator.schema["$id"]
    row_validator = event_validator.evolve(
        schema={"$ref": event_schema + "#/$defs/ExportedContentV4"}
    )
    resource_validator = event_validator.evolve(
        schema={"$ref": event_schema + "#/$defs/SessionResourceReference"}
    )

    def validate(kind, value):
        errors = list(validators[kind].iter_errors(value))
        if errors:
            # 不输出 instance，避免验证错误打印任务正文或密钥。
            raise ValueError(f"{kind} schema 不匹配：{list(errors[0].absolute_path)}")

    manifest = read_json(safe_file(root, "run.json"))
    validate("run", manifest)
    run_uuid = UUID(manifest["runId"])
    if str(run_uuid) != manifest["runId"]:
        raise ValueError("运行标识不是 canonical UUID")
    result_path = root / "result.json"
    result = (
        read_json(safe_file(root, "result.json"))
        if result_path.exists() or result_path.is_symlink()
        else None
    )
    if result is None and success:
        raise ValueError("缺少最终结果")
    if result is not None:
        validate("result", result)
        if result["runId"] != manifest["runId"] or result["build"] != manifest["build"]:
            raise ValueError("结果身份与 manifest 不一致")
        if expected_exit is not None and result["exitCode"] != expected_exit:
            raise ValueError("结果退出码与真实进程不一致")
        if result["exitCode"] == 0:
            success = True
        shutdown = result["shutdown"]
        if result["exitCode"] == 13 and (
            shutdown["outcome"] != "degraded" and shutdown["persistence"]["kind"] == "drained"
        ):
            raise ValueError("关闭失败退出码缺少异常关闭或持久化事实")
    events = []
    events_incomplete = False
    events_sha256 = hashlib.sha256()
    with safe_file(root, "events.jsonl").open("rb") as stream:
        for line in stream:
            events_sha256.update(line)
            if not line.endswith(b"\n"):
                if success:
                    raise ValueError("事件行未完成")
                events_incomplete = True
                break
            event = decode_json(line)
            validate("events", event)
            if event["runId"] != manifest["runId"] or event["eventSeq"] != len(events) + 1:
                raise ValueError("事件运行身份或连续序号无效")
            events.append(event)
    events_sha256 = events_sha256.hexdigest()
    if not events or events[0]["type"] != "runStarted":
        raise ValueError("缺少运行开始事件")
    started = events[0]["data"]
    if (
        started["manifestSha256"] != sha256((root / "run.json").read_bytes())
        or started["runId"] != manifest["runId"]
        or started["build"] != manifest["build"]
    ):
        raise ValueError("manifest 摘要或构建身份不一致")
    members, agents, completions, receipts, seals, calls = {}, {}, {}, {}, {}, {}
    originals = {}
    run_seal = None
    for event in events[1:]:
        kind, data, thread, source = (event[k] for k in ("type", "data", "threadId", "source"))
        if run_seal is not None:
            raise ValueError("运行封口后仍有事件")
        if kind == "runStarted":
            raise ValueError("重复运行开始事件")
        if kind == "agentRegistered":
            if thread != data["threadId"] or thread in members or data["agentId"] in agents:
                raise ValueError("成员身份重复或矛盾")
            parent = data["parentThreadId"]
            if parent is not None and (
                parent not in members or members[parent]["agentId"] != data["parentAgentId"]
            ):
                raise ValueError("成员父子关系无效")
            if parent is None and data["parentAgentId"] is not None:
                raise ValueError("根成员不能有父智能体")
            members[thread], agents[data["agentId"]] = data, thread
            completions[thread], receipts[thread], calls[thread] = {}, {}, set()
        elif kind == "runSealed":
            run_seal = data
        else:
            if thread not in members or thread in seals:
                raise ValueError("未登记成员或成员封口后仍写入")
            initial = members[thread]["initialHistoryCursor"]
            if kind == "inferenceFinished":
                inference = data["billing"]["inferenceId"]
                if inference in receipts[thread]:
                    raise ValueError("重复调用账单")
                if (
                    source["effectSeq"] is not None
                    and source["effectSeq"] <= members[thread]["initialEffectSeq"]
                ):
                    raise ValueError("调用账单早于成员初始水位")
                receipts[thread][inference] = event
            elif kind == "completion":
                header, atom = data["header"]["event"], data["atom"]
                seq, event_id = header["seq"], header["eventId"]
                if event_id in completions[thread] or seq <= initial["historySeq"]:
                    raise ValueError("完成原件重复或早于初始 History 位置")
                if source["historyEventSeq"] != seq or source["historyEventId"] != event_id:
                    raise ValueError("完成原件身份矛盾")
                if (
                    header["entityId"] != atom["entityId"]
                    or header["callId"]
                    != (atom["tool"]["callId"] if atom["tool"] is not None else None)
                    or header["toolName"]
                    != (atom["tool"]["name"] if atom["tool"] is not None else None)
                    or source["turnId"] != header["turnId"]
                    or source["attemptId"] != header["attemptId"]
                    or source["toolCallId"] != header["callId"]
                ):
                    raise ValueError("History event 与 typed head 身份矛盾")
                completions[thread][event_id] = event
                if atom.get("tool"):
                    calls[thread].add(atom["tool"]["callId"])
                originals[event["eventSeq"]] = _read_completion(
                    root, data, row_validator, resource_validator
                )
            elif kind == "threadSealed":
                if (
                    data["threadId"] != thread
                    or data["historyCut"]["historySeq"] < initial["historySeq"]
                ):
                    raise ValueError("成员封口身份无效")
                seals[thread] = data
    trace_complete = bool(result and result["traceComplete"])
    artifact_complete = bool(result and result["artifacts"]["status"] == "complete")
    if result:
        settlement = result["settlement"]
        artifact_report = result["artifacts"]
        member_status = {member["threadId"]: member["status"] for member in settlement["members"]}
        if len(member_status) != len(settlement["members"]):
            raise ValueError("结算成员重复")
        resources = {
            tuple(sorted(item["resource"].items()))
            for item in artifact_report["requiredPersistence"]
        }
        if len(resources) != len(artifact_report["requiredPersistence"]):
            raise ValueError("必需持久化资源回执重复")
        if result["rootThreadId"] is None:
            if (
                members
                or settlement["status"] != "notApplicable"
                or artifact_report["status"] == "complete"
                or (artifact_report["status"] == "partial" and result["exitCode"] != 12)
            ):
                raise ValueError("未建立根运行的结算或产物状态无效")
        elif "notApplicable" in (settlement["status"], artifact_report["status"]):
            raise ValueError("已建立根运行不能省略结算或产物状态")
        if artifact_complete and not trace_complete:
            raise ValueError("完整产物缺少轨迹证据")
        if trace_complete and settlement["status"] != "complete":
            raise ValueError("完整轨迹缺少成员结算证据")
        trace = result["trace"]
        if trace["eventsSha256"] is not None and (
            events_incomplete
            or trace["eventsSha256"] != events_sha256
            or trace["eventCount"] != len(events)
            or trace["lastEventSeq"] != (len(events) or None)
        ):
            raise ValueError("事件摘要或数量不一致")
    if trace_complete:
        if events_incomplete:
            raise ValueError("完整运行包含未完成事件行")
        if (
            not result
            or not run_seal
            or not run_seal["reconciled"]
            or not run_seal["traceComplete"]
        ):
            raise ValueError("缺少完整运行封口")
        if any(run_seal[field] != result[field] for field in ("usageComplete", "costComplete")):
            raise ValueError("结果与运行封口的用量或费用覆盖不一致")
        trace = result["trace"]
        if not trace["sealed"] or trace["eventsSha256"] is None:
            raise ValueError("完整轨迹缺少摘要或封口")
        if (
            set(members) != set(seals)
            or set(members) != set(member_status)
            or len(run_seal["members"]) != len(members)
        ):
            raise ValueError("成员集合未完整封口")
        roots = [thread for thread, member in members.items() if member["parentThreadId"] is None]
        if roots != [result["rootThreadId"]]:
            raise ValueError("根成员不唯一或与结果不一致")
        cuts = {cut["threadId"]: cut for cut in run_seal["members"]}
        if set(cuts) != set(members):
            raise ValueError("最终成员重复或与登记不一致")
        for thread, member in members.items():
            seal, cut = seals[thread], cuts[thread]
            if seal["summary"]["appliedSequence"] != seal["throughEffectSeq"]:
                raise ValueError("用量归并水位与线程最终水位不一致")
            if (
                cut["historyCut"] != seal["historyCut"]
                or cut["throughEffectSeq"] != seal["throughEffectSeq"]
                or not cut["sealed"]
                or cut["agentId"] != member["agentId"]
                or cut["parentAgentId"] != member["parentAgentId"]
                or cut["aborted"] != seal["aborted"]
                or (
                    member_status[thread] == "spawnAborted"
                    and (not seal["aborted"] or seal["status"] != "aborted")
                )
            ):
                raise ValueError("最终成员水位不一致")
            end = seal["historyCut"]["historySeq"]
            if any(
                event["source"]["historyEventSeq"] > end for event in completions[thread].values()
            ):
                raise ValueError("完成原件超出成员 History 封口")
            if len(receipts[thread]) != seal["summary"]["totals"]["inferenceCount"]:
                raise ValueError("调用账单数量与权威用量摘要不一致")
            for receipt in receipts[thread].values():
                effect_seq = receipt["source"]["effectSeq"]
                if (
                    effect_seq is None
                    or not member["initialEffectSeq"] < effect_seq <= seal["throughEffectSeq"]
                ):
                    raise ValueError("调用账单超出封口水位")
            parent, spawn = member["parentThreadId"], member["spawnToolCallId"]
            if spawn is not None and parent is not None and spawn not in calls[parent]:
                raise ValueError("子智能体缺少真实父工具调用")
        if result["usage"] is not None:
            by_thread = result["usage"]["byThread"]
            summaries = {value["threadId"]: value for value in by_thread}
            if set(summaries) != set(seals) or len(summaries) != len(by_thread):
                raise ValueError("用量成员集合不一致")
            for thread, seal in seals.items():
                if (
                    summaries[thread]["summary"] != seal["summary"]
                    or summaries[thread]["throughEffectSeq"] != seal["throughEffectSeq"]
                ):
                    raise ValueError("权威用量摘要与最终水位不一致")
    if success and (
        not artifact_complete
        or result["exitCode"] != 0
        or result["executionOutcome"] != "completed"
        or result["executionError"] is not None
        or result["shutdown"]["outcome"] != "clean"
        or result["shutdown"]["persistence"]["kind"] != "drained"
    ):
        raise ValueError("成功结果缺少完整轨迹或清洁关闭")
    return RunArtifacts(root, manifest, result, events, artifact_complete, originals)
