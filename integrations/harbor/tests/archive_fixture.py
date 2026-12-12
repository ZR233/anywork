"""Current public archive fixture: complete parent/child run with immutable History bodies."""

import copy
import json
from pathlib import Path

from anywork_harbor.artifacts import sha256


def write_archive(root: Path, destination: Path):
    golden = root / "code/pl-studio-run-export/tests/fixtures/run-export/v4"
    destination.mkdir()
    (destination / "contents").mkdir()
    manifest = json.loads((golden / "run.json").read_text())
    result = json.loads((golden / "result.json").read_text())
    template = json.loads((golden / "events.jsonl").read_text().splitlines()[1])
    manifest["exportSchema"]["result"] = 5
    del result["outcome"], result["error"]
    result["schemaVersion"] = 5
    result["shutdown"]["resources"] = []
    result["settlement"] = {
        "status": "complete",
        "members": [
            {"threadId": thread, "status": "settled", "missingObligations": []}
            for thread in ("thread-root", "thread-child-1")
        ],
    }
    result["artifacts"] = {
        "status": "complete",
        "requiredPersistence": [
            {
                "resource": {
                    "domain": domain,
                    "ownerId": f"fixture-{domain}",
                    "agentId": None,
                    "epoch": None,
                    "resourceId": None,
                },
                "status": "committed",
            }
            for domain in ("history", "calls")
        ],
        "captureError": None,
        "coverageReasons": [],
    }
    (destination / "run.json").write_text(json.dumps(manifest))
    empty_source = {key: None for key in template["source"]}
    events = []

    def blob(raw, media="application/json"):
        digest = sha256(raw)
        path = f"contents/{digest}.bin"
        (destination / path).write_bytes(raw)
        return {
            "path": path,
            "byteLength": len(raw),
            "sha256": digest,
            "mediaType": media,
            "encoding": "utf-8",
        }

    def add(kind, data, thread=None, **source):
        event = copy.deepcopy(template)
        event.update(type=kind, data=data, threadId=thread, source=empty_source | source)
        events.append(event)

    def cursor(thread, seq):
        return {"cut": {"token": f"opaque-cut:{thread}:{seq}"}, "historySeq": seq}

    def member(thread, parent=None):
        return {
            "agentId": thread,
            "threadId": thread,
            "parentAgentId": parent,
            "parentThreadId": parent,
            "role": "executor" if parent else None,
            "workspaceId": "fixture-workspace",
            "spawnToolCallId": "call-spawn-1" if parent else None,
            "initialEffectSeq": 0,
            "initialHistoryCursor": cursor(thread, 0),
        }

    def completion(thread, seq, suffix, body, tool=None, *, parent_input=False):
        data = copy.deepcopy(template["data"])
        atom, header = data["atom"], data["header"]["event"]
        event_id, entity_id = f"event-{suffix}", f"entity-{suffix}"
        inference = "inference-child" if thread == "thread-child-1" else "inference-root"
        channel = "parentAgent" if parent_input else "final"
        atom.update(
            entityId=entity_id,
            tool=tool,
            entityKind="toolCall" if tool else "text",
            textChannel=None if tool else channel,
            singleVisibility=None if tool else "content",
        )
        header.update(
            seq=seq,
            eventId=event_id,
            entityId=entity_id,
            runId=f"run-{thread}",
            attemptId=inference,
            callId=tool["callId"] if tool else None,
            toolName=tool["name"] if tool else None,
            timelineRole="work" if tool else "boundary",
            kind="toolCompleted" if tool else "textCompleted",
        )
        header["original"].update(
            originalKind=atom["entityKind"], toolName=tool["name"] if tool else None
        )
        if parent_input:
            header.update(
                messageId="message-child-task",
                source={
                    "kind": "inboxMessage",
                    "sourceId": "thread-root",
                    "messageId": "message-child-task",
                },
            )
        payload = {
            "contract": "anywork.event/3",
            "type": "tool" if tool else "text",
            "meta": atom,
            "data": {"channel": channel},
            "turnId": header["turnId"],
        }
        entries = []
        if tool:
            payload["data"] = {
                "invocation": {"toolCallId": tool["callId"], "name": tool["name"]},
                "state": {"kind": "succeeded"},
            }
            payload["arguments"] = '{"task":"analyze"}'
            if body:
                material = blob(body.encode(), "text/plain")
                reference = {
                    "resourceId": "pl.studio.resource:019a901a-2345-789a-8abc-0123456789ab",
                    "bytes": material["byteLength"],
                    "mediaType": "text/plain",
                }
                payload["result"] = reference
                entries.append(
                    {
                        "jsonPointer": "/result",
                        "resourceRef": reference,
                        "role": "toolOutput",
                        **material,
                    }
                )
        else:
            payload["text"] = body
        data["payload"] = blob(json.dumps(payload).encode())
        data["contentsManifest"] = blob(
            b"".join(json.dumps(value).encode() + b"\n" for value in entries),
            "application/x-ndjson",
        )
        add(
            "completion",
            data,
            thread,
            historyEventId=event_id,
            historyEventSeq=seq,
            turnId=header["turnId"],
            attemptId=inference,
            toolCallId=header["callId"],
        )

    def bill(thread, input_tokens, output_tokens, amount):
        add(
            "inferenceFinished",
            {
                "status": "committed",
                "auxiliary": thread == "thread-root",
                "billing": {
                    "inferenceId": "inference-child"
                    if thread == "thread-child-1"
                    else "inference-root",
                    "accountId": "fixture",
                    "modelId": "vendor/golden-model",
                    "recordedAt": 1763046000010,
                    "billingContext": {
                        "accountId": "fixture",
                        "accountModelId": "vendor/golden-model",
                        "modelIdentity": {"providerId": "vendor", "modelId": "golden-model"},
                        "startedAt": 1763046000000,
                        "serviceTier": None,
                        "standardTariff": None,
                        "billingPolicy": {"kind": "subscription", "overage": {"kind": "included"}},
                    },
                    "purpose": "title" if thread == "thread-root" else "main",
                    "accounting": {
                        "usage": {
                            "inputTokens": input_tokens,
                            "outputTokens": output_tokens,
                            "cacheReadTokens": 0,
                            "cacheWriteTokens": 0,
                            "reasoningTokens": 0,
                            "totalTokens": input_tokens + output_tokens,
                        },
                        "costs": {
                            "standard": {
                                "value": {
                                    "kind": "known",
                                    "amount": {"amount": amount, "currency": "USD"},
                                    "evidence": "officialTariff",
                                },
                                "tariffSnapshot": None,
                                "breakdown": None,
                            },
                            "actual": {
                                "value": {
                                    "kind": "zero",
                                    "currency": None,
                                    "reason": "subscriptionIncluded",
                                    "evidence": "billingPolicy",
                                },
                                "tariffSnapshot": None,
                                "breakdown": None,
                            },
                        },
                        "requestStartedAt": None,
                    },
                },
            },
            thread,
            effectSeq=1,
        )

    add(
        "runStarted",
        {
            "runId": manifest["runId"],
            "build": manifest["build"],
            "manifestSha256": sha256((destination / "run.json").read_bytes()),
        },
    )
    root_member, child_member = member("thread-root"), member("thread-child-1", "thread-root")
    add("agentRegistered", root_member, "thread-root")
    completion("thread-root", 1, "spawn", "", {"callId": "call-spawn-1", "name": "spawn_agent"})
    add("agentRegistered", child_member, "thread-child-1")
    completion("thread-child-1", 1, "child-input", "child-export-input", parent_input=True)
    bill("thread-child-1", 40, 10, "0.002")
    completion(
        "thread-child-1", 2, "child-tool", "A" * 1024, {"callId": "call-child", "name": "inspect"}
    )
    completion("thread-root", 2, "root-final", result["finalText"])
    bill("thread-root", 100, 25, "0.005")
    cuts = []
    for entry in (child_member, root_member):
        thread = entry["threadId"]
        final_cut = cursor(thread, 2)
        summary = next(x["summary"] for x in result["usage"]["byThread"] if x["threadId"] == thread)
        add(
            "threadSealed",
            {
                "threadId": thread,
                "throughEffectSeq": 1,
                "historyCut": final_cut,
                "summary": summary,
                "status": "completed",
                "aborted": False,
                "error": None,
            },
            thread,
        )
        cuts.append(
            {
                "threadId": thread,
                "agentId": entry["agentId"],
                "parentAgentId": entry["parentAgentId"],
                "role": entry["role"],
                "throughEffectSeq": 1,
                "historyCut": final_cut,
                "aborted": False,
                "sealed": True,
            }
        )
    add(
        "runSealed",
        {
            "members": cuts,
            "reconciled": True,
            "reconcileError": None,
            "traceComplete": True,
            "usageComplete": True,
            "costComplete": True,
        },
    )
    raw = b"".join(
        json.dumps(event | {"eventSeq": i}).encode() + b"\n" for i, event in enumerate(events, 1)
    )
    (destination / "events.jsonl").write_bytes(raw)
    result["trace"].update(
        eventsSha256=sha256(raw), eventCount=len(events), lastEventSeq=len(events)
    )
    (destination / "result.json").write_text(json.dumps(result))
    return destination
