"""Compare a stable, scoped checkout to HEAD or a previous private review snapshot."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def git(*args, env=None, data=None):
    return subprocess.run(
        ["git", "--literal-pathspecs", *args],
        check=True, stdout=subprocess.PIPE, input=data, env=env,
    ).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch", type=Path, help="private session directory outside the checkout")
    parser.add_argument("paths", nargs="+", type=Path, help="literal paths from the checkout root")
    parser.add_argument("--since", type=Path, help="snapshot printed by the preceding review")
    args = parser.parse_args()
    root = Path.cwd()
    scratch = args.scratch.resolve(strict=True)
    if git("rev-parse", "--show-prefix").strip() or root in (scratch, *scratch.parents):
        parser.error("use the checkout root and a separate private session directory")
    if any(p.is_absolute() or p.drive or ".." in p.parts for p in args.paths):
        parser.error("provide repository-relative paths")
    paths = sorted(set(map(str, args.paths)))
    if git("ls-files", "--unmerged", "--", *paths):
        parser.error("resolve conflicts in the review scope first")
    head = git("rev-parse", "--verify", "HEAD").decode().strip()
    scope = {"root": str(root), "head": head, "paths": paths}
    objects = os.fsdecode(git("rev-parse", "--git-path", "objects").rstrip(b"\n"))
    alternates = [Path(objects).resolve()]
    base = head
    if args.since:
        previous = args.since.resolve(strict=True)
        if previous.parent != scratch or not previous.name.startswith("review-"):
            parser.error("choose a snapshot from the same session")
        record = json.loads((previous / "snapshot.json").read_text(encoding="utf-8"))
        base = record.pop("tree")
        if record != scope or len(base) != len(head) or any(c not in "0123456789abcdef" for c in base):
            parser.error("scope or HEAD changed, start a fresh review")
        alternates.append(previous / "objects")

    # Never stage in the user's index or write dangling blobs to their object store.
    snapshot = Path(tempfile.mkdtemp(prefix="review-", dir=scratch))
    (snapshot / "objects").mkdir()
    env = dict(os.environ, GIT_INDEX_FILE=str(snapshot / "index"),
               GIT_OBJECT_DIRECTORY=str(snapshot / "objects"),
               GIT_ALTERNATE_OBJECT_DIRECTORIES=json.dumps(str(alternates[0]), ensure_ascii=False),
               GIT_OPTIONAL_LOCKS="0")
    git("read-tree", head, env=env)
    files = git("ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *paths, env=env)
    if files:
        git("add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul", env=env, data=files)
    tree = git("write-tree", env=env).decode().strip()
    if git("rev-parse", "HEAD").decode().strip() != head:
        parser.error("HEAD changed during review")
    (snapshot / "snapshot.json").write_text(json.dumps(dict(scope, tree=tree)), encoding="utf-8")
    print(f"snapshot {snapshot}\nHEAD {head}\nbase {base}\ntree {tree}", flush=True)
    # Only the comparison reads the preceding snapshot. This snapshot is self-contained
    # relative to HEAD even after previous review directories are removed.
    env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.pathsep.join(
        json.dumps(str(p), ensure_ascii=False) for p in alternates
    )
    subprocess.run(["git", "diff", "--no-ext-diff", "--no-textconv", base, tree], check=True, env=env)


if __name__ == "__main__":
    main()
