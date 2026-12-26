#!/usr/bin/env python3
"""Select the validation scope and paid test matrix for a GitHub Actions event."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
from pathlib import Path


# GitHub's runner of each platform, which also names the check, and WarpBuild's.
RUNNERS = {
    "ubuntu-latest": "warp-ubuntu-latest-x64-8x",
    "macos-latest": "warp-macos-latest-arm64-6x",
    "windows-latest": "warp-windows-latest-x64-32x",
}


def paths_between(base: str, head: str, *, cwd: Path | None = None) -> list[str]:
    """Include deleted files and both sides of a rename in the validation decision."""
    output = subprocess.check_output(
        ["git", "diff", "--name-only", "--no-renames", "-z", base, head, "--"], cwd=cwd
    )
    return [os.fsdecode(path) for path in output.split(b"\0") if path]


def is_documentation_path(path: str) -> bool:
    normalized = path.removeprefix("./")
    return bool(normalized) and (
        normalized == "LICENSE"
        or normalized.endswith(".md") and (
            "/" not in normalized or normalized.startswith(("almanac/", "docs/"))
        )
    )


# The lean path is deliberately limited to Felipe's own same-repository PRs.
# Anything outside ordinary Rust sources/tests/docs, or touching a known
# platform, agent, editing-engine, plugin, or persistence boundary, stays standard.
OWNER = "fcoury"
RISK_PREFIXES = (
    "src/action", "src/agent", "src/assets", "src/buffer", "src/clipboard",
    "src/config", "src/editing", "src/embedded_terminal", "src/file_io",
    "src/glibc", "src/grammar", "src/keyboard", "src/language", "src/lib.rs",
    "src/local_paths", "src/local_walk", "src/lsp", "src/main.rs", "src/plugin",
    "src/private_storage", "src/publication", "src/self_check", "src/session",
    "src/startup", "src/sync", "src/terminal", "src/termination", "src/update",
    "src/workspace_access", "src/workspace_paths", "src/editor/agent_",
    "src/editor/buffer_", "src/editor/felix", "src/editor/file_watch",
    "src/editor/native", "src/editor/plugin", "src/editor/workspace_session",
    "src/editor/lsp_", "src/editor/keyboard", "src/editor/terminal",
    "src/ui/text_link", "src/theme/layout",
)


def simple_owner_path(path: str) -> bool:
    if is_documentation_path(path):
        return True
    return (
        path.endswith(".rs")
        and path.startswith(("src/", "tests/"))
        and not path.startswith(RISK_PREFIXES)
    )


def select_mode(
    event: str, changed_paths: list[str], manual_scope: str, *,
    person: str = "", in_repository: bool = False, head_ref: str = "",
    force_standard: bool = False,
) -> str:
    if event == "schedule":
        return "standard"
    if event == "workflow_dispatch":
        return manual_scope
    if event == "pull_request":
        # Release candidates must exercise Windows even when only version/docs changed.
        if head_ref.lower().startswith("release/v"):
            return "full"
        if force_standard:
            return "standard"
        if changed_paths and all(is_documentation_path(path) for path in changed_paths):
            return "docs"
        if (
            person.lower() == OWNER and in_repository and 0 < len(changed_paths) <= 8
            and all(simple_owner_path(path) for path in changed_paths)
        ):
            return "lean"
        return "standard"
    if event == "push":
        return "smoke"
    raise ValueError(f"unsupported event: {event}")


def warpbuild_platforms(
    event: str, *, users: list[str], person: str, in_repository: bool
) -> set[str]:
    """Return the platforms whose tests run on WarpBuild instead of GitHub.

    The other workflows repeat this rule for their own jobs, because an expression
    can't call a script. See docs/CI_COST_CONTROLS.md.
    """
    listed = person.lower() in (user.lower() for user in users)
    if event == "pull_request" and listed and in_repository:
        return set(RUNNERS)
    if event == "workflow_dispatch" and listed:
        return set(RUNNERS)
    # Nobody waits for these runs, but GitHub often has no Mac.
    if event == "push" and users:
        return set()
    if event == "schedule" and users:
        return {"macos-latest"}
    return set()


def matrix_for(mode: str, warpbuild: set[str]) -> dict[str, list[dict[str, str]]]:
    if mode == "full":
        platforms = list(RUNNERS)
    elif mode == "standard":
        platforms = ["ubuntu-latest", "macos-latest"]
    elif mode in ("lean", "smoke", "docs"):
        # The test job is skipped for `docs`, but a valid matrix keeps the
        # workflow expression well-formed before the job-level condition runs.
        platforms = ["ubuntu-latest"]
    else:
        raise ValueError(f"unsupported validation mode: {mode}")
    return {
        "include": [
            {"name": name, "runner": RUNNERS[name] if name in warpbuild else name}
            for name in platforms
        ]
    }


def write_outputs(path: Path, *, mode: str, matrix: dict[str, object]) -> None:
    with path.open("a", encoding="utf-8") as output:
        output.write(f"mode={mode}\n")
        output.write(f"matrix={json.dumps(matrix, separators=(',', ':'))}\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--event", required=True)
    parser.add_argument("--changed-paths", type=Path)
    parser.add_argument("--base")
    parser.add_argument("--head")
    parser.add_argument("--manual-scope", choices=("full", "smoke"), default="full")
    parser.add_argument(
        "--github-output",
        type=Path,
        default=Path(os.environ["GITHUB_OUTPUT"]) if "GITHUB_OUTPUT" in os.environ else None,
    )
    args = parser.parse_args()

    changed_paths = []
    if args.event == "pull_request" and args.base and args.head:
        changed_paths = paths_between(args.base, args.head)
    elif args.changed_paths is not None and args.changed_paths.exists():
        changed_paths = args.changed_paths.read_text(encoding="utf-8").splitlines()

    person = os.environ.get("PERSON", "")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    in_repository = bool(repo) and os.environ.get("HEAD_REPOSITORY") == repo
    mode = select_mode(
        args.event, changed_paths, args.manual_scope, person=person,
        in_repository=in_repository, head_ref=os.environ.get("GITHUB_HEAD_REF", ""),
        force_standard=os.environ.get("FORCE_STANDARD") == "true",
    )
    warpbuild = warpbuild_platforms(
        args.event,
        users=json.loads(os.environ.get("WARP_USERS") or "[]"),
        person=person,
        in_repository=in_repository,
    )
    matrix = matrix_for(mode, warpbuild)
    if args.github_output is not None:
        write_outputs(args.github_output, mode=mode, matrix=matrix)
    else:
        print(json.dumps({"mode": mode, "matrix": matrix}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
