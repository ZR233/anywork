"""Observable validation attempts in native traces. Never evaluate shell commands."""

import json
import re
import shlex
from collections import Counter
from dataclasses import dataclass, field

from .artifacts import CompletionOriginal, RunArtifacts


def _text(artifacts: RunArtifacts, original: CompletionOriginal, name: str):
    entry = original.contents.get("/" + name)
    if entry is not None:
        if entry["encoding"] == "utf-8":
            return artifacts.content(entry).decode("utf-8", errors="replace")
        return None
    return original.payload.get(name)


def _kind(argv):
    if not argv or "--help" in argv or "-h" in argv:
        return None
    program = argv[0].rsplit("/", 1)[-1]
    action = argv[1] if len(argv) > 1 else ""
    if program == "cargo" and action in {"check", "clippy", "build", "test"}:
        return "check" if action == "clippy" else action
    if program in {"pytest", "pytest.exe"} or (
        program in {"python", "python3"} and argv[1:3] == ["-m", "pytest"]
    ):
        return "test"
    if program in {"npm", "pnpm", "yarn", "go", "dart", "flutter", "dotnet"}:
        if action == "run" and len(argv) > 2:
            action = argv[2]
        if action in {"test", "build", "check"}:
            return action
    return None


def _unwrap(argv):
    # Remove common launch prefixes only at command boundaries.
    i = 0
    while i < len(argv):
        name = argv[i].rsplit("/", 1)[-1]
        if re.match(r"[A-Za-z_][A-Za-z_0-9]*=", argv[i]) or name == "env":
            i += 1
        elif name == "nice":
            i += 1
            if argv[i : i + 1] == ["-n"]:
                i += 2
        else:
            break
    return argv[i:]


def _commands(command):
    """Recognize direct commands only. Skip common heredocs such as written test reports."""
    if isinstance(command, list) and all(isinstance(x, str) for x in command):
        if (
            len(command) >= 3
            and command[1] in ("-c", "-lc")
            and command[0].split("/")[-1] in ("bash", "sh")
        ):
            command = command[2]
        else:
            yield _unwrap(command)
            return
    if not isinstance(command, str):
        return
    delimiter = None
    for line in command.splitlines():
        if delimiter is not None:
            if line.lstrip("\t") == delimiter:
                delimiter = None
            continue
        here = re.search(r"""(?<!<)<<-?(?!<)\s*['"]?(\w+)""", line)
        if here:
            delimiter = here[1]
        if not any(word in line for word in ("build", "test", "check", "clippy")):
            continue
        lexer = shlex.shlex(line, posix=True, punctuation_chars=True)
        lexer.whitespace_split = True
        try:
            tokens = list(lexer)
        except ValueError:
            continue
        argv = []
        redirected = False
        for token in tokens:
            if token in {";", "&&", "||", "|", "&", "(", ")"}:
                yield _unwrap(argv)
                argv = []
                redirected = False
            elif token.startswith((">", "<")):
                redirected = True
            elif not redirected:
                argv.append(token)
        yield _unwrap(argv)


@dataclass
class ValidationMetrics:
    counts: Counter = field(default_factory=Counter)
    checking_executors: set = field(default_factory=set)
    builds: set = field(default_factory=set)
    reviewer_finished: dict = field(default_factory=dict)
    root_calls: list = field(default_factory=list)

    def observe(self, artifacts, original, tool, role, thread_id, workspace, start, finish, state):
        if tool == "submit_report" and role == "reviewer" and state == "succeeded":
            args = _text(artifacts, original, "arguments")
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except ValueError:
                    return
            review = args.get("review") if isinstance(args, dict) else None
            if isinstance(review, dict):
                self.counts["reviewReports"] += 1
                self.counts["needsChangesReports"] += int(
                    review.get("disposition") == "needsChanges"
                )
        if tool != "exec" or state == "denied":
            return
        command = _text(artifacts, original, "command")
        actions = {(kind, tuple(argv)) for argv in _commands(command) if (kind := _kind(argv))}
        if not actions:
            return
        for kind in {kind for kind, _ in actions}:
            self.counts[kind + "Calls"] += 1
            if role == "executor":
                if kind == "check":
                    self.checking_executors.add(thread_id)
                    self.counts["sharedExecutorCheckCalls"] += 1
                elif kind == "test":
                    self.counts["sharedExecutorTestCalls"] += 1
        if any(
            "Blocking waiting for file lock" in str(_text(artifacts, original, name) or "")
            for name in ("stdoutRef", "stderrRef")
        ):
            self.counts["buildLockWaitCalls"] += 1
        # Only compare invocations from the same workspace and recorded working directory.
        if not workspace:
            return
        cwd = original.payload.get("cwd")
        keys = {(workspace, cwd, argv) for _, argv in actions}
        builds = {(workspace, cwd, argv) for kind, argv in actions if kind == "build"}
        if self.builds.intersection(builds):
            self.counts["repeatedBuildCalls"] += 1
        self.builds.update(builds)
        if role == "reviewer" and finish is not None:
            for key in keys:
                self.reviewer_finished[key] = min(finish, self.reviewer_finished.get(key, finish))
        elif role == "root" and start is not None:
            self.root_calls.append((start, keys))

    def summary(self):
        # Different threads can flush in a different order. Compare native times.
        repeated = sum(
            any(
                key in self.reviewer_finished and self.reviewer_finished[key] <= start
                for key in keys
            )
            for start, keys in self.root_calls
        )
        counts = {
            k: self.counts[k]
            for k in (
                "checkCalls",
                "buildCalls",
                "testCalls",
                "repeatedBuildCalls",
                "buildLockWaitCalls",
                "reviewReports",
                "needsChangesReports",
                "sharedExecutorCheckCalls",
                "sharedExecutorTestCalls",
            )
        }
        return {
            **counts,
            "sharedCheckingExecutors": len(self.checking_executors),
            "rootRepeatedReviewerCalls": repeated,
        }
