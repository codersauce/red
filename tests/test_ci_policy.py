import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.check_plugin_api import check as check_api
from scripts.ci_gate import ALWAYS_REQUIRED, gate_errors
from scripts.check_release import (
    ENGINE_NOTICES,
    MAX_PROGRAM_BYTES,
    NOTICES,
    engine_errors,
    glibc_errors,
    notice_errors,
    program_errors,
)
from scripts.ci_matrix import RUNNERS, matrix_for, paths_between, select_mode, warpbuild_platforms


REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = REPOSITORY_ROOT / ".github/workflows"
REPOSITORY = "codersauce/red"


class JsonList(list):
    """A list that has no value at a missing index, as in GitHub's expressions."""

    def __getitem__(self, index):
        return super().__getitem__(index) if index < len(self) else None


def evaluate(expression: str, context: dict[str, object]) -> object:
    """Evaluate the part of GitHub's expression syntax that choosing a runner needs."""

    def lookup(path: str) -> object:
        value: object = context
        for index, name in enumerate(names := path.split(".")):
            if name == "*":
                key = names[index + 1]
                return [item[key] for item in value or []]
            value = value.get(name) if isinstance(value, dict) else None
        return value

    def contains(values: list[str], value: str | None) -> bool:
        return (value or "").lower() in [item.lower() for item in values]

    def translate(token: re.Match[str]) -> str:
        text = token.group()
        operators = {"&&": " and ", "||": " or ", "!": " not "}
        if text in operators or text.startswith("'") or text.endswith("("):
            return operators.get(text, text)
        return f"lookup({text!r})"

    source = re.sub(r"'[^']*'|&&|\|\||!(?!=)|[A-Za-z_][\w.*]*\(?", translate, expression)
    functions = {
        "lookup": lookup,
        "contains": contains,
        "startsWith": lambda text, prefix: (text or "").lower().startswith(prefix.lower()),
        "fromJSON": lambda text: JsonList(json.loads(text)),
    }
    return eval(" ".join(source.split()), {"__builtins__": {}}, functions)


def event(
    name: str = "pull_request",
    *,
    author: str = "listed",
    repository: str = REPOSITORY,
    labels: tuple[str, ...] = (),
    actor: str = "listed",
    users: str | None = '["listed","also-listed"]',
    inputs: dict[str, bool] | None = None,
) -> dict[str, object]:
    payload: dict[str, object] = {}
    if name == "pull_request":
        payload["pull_request"] = {
            "user": {"login": author},
            "head": {"repo": {"full_name": repository}},
            "labels": [{"name": label} for label in labels],
        }
    return {
        "github": {
            "event_name": name,
            "repository": REPOSITORY,
            "actor": actor,
            "event": payload,
        },
        "vars": {} if users is None else {"WARP_USERS": users},
        "inputs": inputs or {},
    }


FAST = {"fast_intel": True, "fast_windows": True, "use_warpbuild": True}
# Runs that never use WarpBuild.
OUTSIDERS = {
    "unlisted author": event(author="someone", labels=("ci-fast",)),
    "fork of a listed author": event(repository="listed/red", labels=("ci-fast",)),
    "fork": event(author="someone", repository="someone/red", labels=("ci-fast",)),
    "deleted fork": event(repository=None, labels=("ci-fast",)),
    "bot": event(author="dependabot[bot]", labels=("ci-fast",)),
    "manual run by someone else": event("workflow_dispatch", actor="someone", inputs=FAST),
    **{
        f"{name} with {users!r}": event(name, users=users, labels=("ci-fast",), inputs=FAST)
        for name in ("pull_request", "push", "schedule", "workflow_dispatch")
        for users in (None, "", "[]")
    },
}
# Runs for a person in the list.
PEOPLE = {
    "listed author": event(),
    "listed author in other case": event(author="Also-Listed"),
    "someone else pushes to a listed author's PR": event(actor="someone"),
    "manual run": event("workflow_dispatch"),
}
FAST_PEOPLE = {
    "listed author with label": event(labels=("ci-fast",)),
    "listed author in other case with label": event(author="Also-Listed", labels=("ci-fast",)),
    "someone else pushes to labeled PR": event(actor="someone", labels=("ci-fast",)),
    "manual paid opt-in": event("workflow_dispatch", inputs={"use_warpbuild": True}),
}
PUSH = {"push": event("push"), "push by someone else": event("push", actor="someone")}
SCHEDULE = {"schedule": event("schedule", actor="someone")}


def runner(workflow: str, job: str, context: dict[str, object], **matrix: str) -> object:
    """Evaluate `runs-on` of a job, following a YAML alias to its anchor."""
    text = (WORKFLOWS / workflow).read_text(encoding="utf-8")
    block = re.split(r"\n  (?=\S)", text.split(f"\n  {job}:\n", 1)[1], maxsplit=1)[0]
    if alias := re.search(r"runs-on: \*(\w+)", block):
        block = text.split(f"runs-on: &{alias[1]} ", 1)[1]
        block = "runs-on: " + block
    expression = re.search(r"runs-on: .*?\$\{\{(.*?)\}\}", block, re.DOTALL)[1]
    return evaluate(expression, {**context, "matrix": matrix})


class CiMatrixTest(unittest.TestCase):
    def test_release_pull_requests_keep_the_cross_platform_matrix(self) -> None:
        self.assertEqual(select_mode("pull_request", ["README.md"], "full", head_ref="release/v1.0.0"), "full")
        for warpbuild, runners in [(set(), list(RUNNERS)), (set(RUNNERS), list(RUNNERS.values()))]:
            matrix = matrix_for("full", warpbuild)["include"]
            self.assertEqual(
                [entry["name"] for entry in matrix],
                ["ubuntu-latest", "macos-latest", "windows-latest"],
            )
            self.assertEqual([entry["runner"] for entry in matrix], runners)

    def test_documentation_only_pull_requests_skip_paid_tests(self) -> None:
        self.assertEqual(
            select_mode(
                "pull_request",
                ["README.md", "almanac/reference/validation/ci-and-validation.md"],
                "full",
            ),
            "docs",
        )

    def test_deleted_and_renamed_sources_select_code_checks(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def git(*args: str) -> str:
                return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

            git("init", "-q")
            (root / "old.rs").write_text("old")
            (root / "deleted.rs").write_text("deleted")
            git("add", ".")
            base = git("write-tree")
            (root / "old.rs").rename(root / "reference.md")
            (root / "deleted.rs").unlink()
            git("add", "-A")
            changed = paths_between(base, git("write-tree"), cwd=root)

        self.assertCountEqual(changed, ["old.rs", "deleted.rs", "reference.md"])
        self.assertEqual(select_mode("pull_request", changed, "full"), "standard")

    def test_empty_or_mixed_pull_request_diff_fails_safe(self) -> None:
        self.assertEqual(select_mode("pull_request", [], "full"), "standard")
        self.assertEqual(
            select_mode("pull_request", ["docs/ci.md", ".github/workflows/ci.yml"], "full"),
            "standard",
        )

    def test_lean_only_for_felipe_and_small_ordinary_changes(self) -> None:
        paths = ["src/ui/statusline.rs", "tests/statusline.rs"]
        owner = {"person": "fcoury", "in_repository": True}
        self.assertEqual(select_mode("pull_request", paths, "full", **owner), "lean")
        self.assertEqual(select_mode("pull_request", paths, "full", person="fcoury", in_repository=False), "standard")
        self.assertEqual(select_mode("pull_request", paths, "full", person="other", in_repository=True), "standard")
        self.assertEqual(select_mode("pull_request", paths, "full", force_standard=True, **owner), "standard")
        for risky in ("Cargo.lock", ".github/workflows/ci.yml", "src/clipboard.rs", "src/editor/agent_terminals.rs", "src/buffer.rs", "crates/felix-core/src/lib.rs", "tests/fixtures/example.md"):
            with self.subTest(risky=risky):
                self.assertEqual(select_mode("pull_request", paths + [risky], "full", **owner), "standard")
        self.assertEqual(select_mode("pull_request", [f"src/ui/test{i}.rs" for i in range(9)], "full", **owner), "standard")
        self.assertEqual(select_mode("pull_request", [], "full", **owner), "standard")
        self.assertEqual(select_mode("pull_request", paths, "full", head_ref="release/v1.0", **owner), "full")
        self.assertEqual(matrix_for("lean", set(RUNNERS))["include"], [{"name": "ubuntu-latest", "runner": RUNNERS["ubuntu-latest"]}])
        self.assertEqual([entry["name"] for entry in matrix_for("standard", set(RUNNERS))["include"]], ["ubuntu-latest", "macos-latest"])

    def test_core_editor_dispatch_and_persistence_stay_standard(self) -> None:
        owner = {"person": "fcoury", "in_repository": True}
        for path in ("src/editor.rs", "src/editor/save.rs", "src/editor/edit_batch.rs"):
            with self.subTest(path=path):
                mode = select_mode("pull_request", [path], "full", **owner)
                self.assertEqual(mode, "standard")
                self.assertEqual(
                    [entry["runner"] for entry in matrix_for(mode, set())["include"]],
                    ["ubuntu-latest", "macos-latest"],
                )

    def test_pushes_use_one_linux_smoke_runner(self) -> None:
        self.assertEqual(select_mode("push", [], "full"), "smoke")
        self.assertEqual(
            matrix_for("smoke", {"ubuntu-latest"})["include"],
            [{"name": "ubuntu-latest", "runner": "warp-ubuntu-latest-x64-8x"}],
        )

    def test_manual_dispatch_honors_the_requested_scope(self) -> None:
        self.assertEqual(select_mode("workflow_dispatch", [], "full"), "full")
        self.assertEqual(select_mode("workflow_dispatch", [], "smoke"), "smoke")


class RunnerPolicyTest(unittest.TestCase):
    LINUX = "warp-ubuntu-latest-x64-8x"
    # Workflow, job, matrix key, GitHub's runner and opt-in WarpBuild runner.
    JOBS = [
        ("plugin-check.yml", "rpc-json-workbench", "os", "macos-latest", None),
        ("plugin-check.yml", "lua-author-tools", "os", "macos-latest", None),
        ("plugin-check.yml", "bundled-plugins", "os", "ubuntu-latest", LINUX),
        ("installers.yml", "unix-fixture", "os", "macos-latest", None),
        ("installers.yml", "release-smoke", "os", "macos-15", None),
        ("performance.yml", "navigation", "os", "macos-latest", None),
        ("performance.yml", "navigation", "os", "ubuntu-latest", LINUX),
        ("nix-package.yml", "build", "runner", "macos-15", None),
        ("felix-conformance.yml", "compare", "os", "ubuntu-24.04", LINUX),
        ("felix-conformance.yml", "cm6-cases", "os", "ubuntu-24.04", LINUX),
    ]

    def test_test_suite_runners_depend_on_event_and_person(self) -> None:
        everything = set(RUNNERS)
        for contexts, expected in [
            (FAST_PEOPLE, everything),
            (PEOPLE, set()),
            (PUSH, set()),
            (SCHEDULE, set()),
            (OUTSIDERS, set()),
        ]:
            for name, context in contexts.items():
                with self.subTest(name):
                    github = context["github"]
                    pull = github["event"].get("pull_request", {})
                    head = pull.get("head", {}).get("repo", {}).get("full_name")
                    self.assertEqual(
                        warpbuild_platforms(
                            github["event_name"],
                            users=json.loads(context["vars"].get("WARP_USERS") or "[]"),
                            person=pull.get("user", {}).get("login") or github["actor"],
                            in_repository=head == REPOSITORY,
                            fast_requested=bool(context["inputs"].get("use_warpbuild") or any(label["name"] == "ci-fast" for label in pull.get("labels", []))),
                        ),
                        expected,
                    )

    def test_plan_passes_the_runners_to_the_test_suite(self) -> None:
        workflow = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
        suite = workflow.split("\n  test:\n", 1)[1].split("\n  clippy:\n", 1)[0]
        self.assertIn("runs-on: ${{ matrix.runner }}\n", suite)
        with tempfile.TemporaryDirectory() as directory:
            for name, context, expected_runners in [
                ("listed author default free", event(), ["ubuntu-latest", "macos-latest"]),
                ("listed author paid opt-in", event(labels=("ci-fast",)), [RUNNERS["ubuntu-latest"], RUNNERS["macos-latest"]]),
                ("fork with label", event(repository="listed/red", labels=("ci-fast",)), ["ubuntu-latest", "macos-latest"]),
                ("no list with label", event(users=None, labels=("ci-fast",)), ["ubuntu-latest", "macos-latest"]),
                ("manual default run", event("workflow_dispatch"), list(RUNNERS)),
                ("manual paid run", event("workflow_dispatch", inputs={"use_warpbuild": True}), list(RUNNERS.values())),
                ("schedule", event("schedule"), ["ubuntu-latest", "macos-latest"]),
            ]:
                with self.subTest(name):
                    settings = {}
                    for key in ("WARP_USERS", "PERSON", "HEAD_REPOSITORY", "FAST_REQUESTED"):
                        value = re.search(rf" {key}: \$\{{\{{(.*?)\}}\}}", workflow)[1]
                        evaluated = evaluate(value, context)
                        settings[key] = str(evaluated).lower() if isinstance(evaluated, bool) else evaluated or ""
                    output = Path(directory) / "output"
                    output.write_text("")
                    subprocess.run(
                        [
                            sys.executable,
                            "scripts/ci_matrix.py",
                            "--event",
                            context["github"]["event_name"],
                            "--github-output",
                            str(output),
                        ],
                        cwd=REPOSITORY_ROOT,
                        # Don't inherit the branch that this test itself runs on.
                        env={**os.environ, **settings, "GITHUB_REPOSITORY": REPOSITORY, "GITHUB_HEAD_REF": ""},
                        check=True,
                    )
                    matrix = json.loads(output.read_text().split("matrix=", 1)[1])
                    self.assertEqual([entry["runner"] for entry in matrix["include"]], expected_runners)

    def test_other_jobs_follow_the_same_rule(self) -> None:
        for workflow, job, key, system, warp in self.JOBS:
            warp = warp or f"warp-{system}-arm64-6x"
            for contexts, expected in [
                (FAST_PEOPLE, warp),
                ({**PEOPLE, **PUSH, **SCHEDULE, **OUTSIDERS}, system),
            ]:
                for name, context in contexts.items():
                    if (workflow, name.split()[0]) == ("performance.yml", "push"):
                        continue
                    with self.subTest(workflow=workflow, job=job, event=name):
                        self.assertEqual(
                            runner(workflow, job, context, **{key: system}), expected
                        )

    def test_release_uses_warpbuild_only_in_a_manual_opt_in(self) -> None:
        opt_in = FAST_PEOPLE["manual paid opt-in"]
        others = {
            **PEOPLE, **PUSH, **SCHEDULE, **OUTSIDERS,
            "listed author with label": event(labels=("ci-fast",)),
            "tag push with the input": event("push", inputs=FAST),
        }
        mac = "macos-15"
        for workflow, job in [
            ("release.yml", "build"),
            ("release.yml", "smoke"),
            ("release.yml", "sign-revide"),
            ("revide.yml", "desktop"),
        ]:
            with self.subTest(workflow=workflow, job=job, event="manual paid opt-in"):
                self.assertEqual(runner(workflow, job, opt_in, os=mac), "warp-macos-15-arm64-6x")
            for name, context in others.items():
                with self.subTest(workflow=workflow, job=job, event=name):
                    self.assertEqual(runner(workflow, job, context, os=mac), mac)
            if job == "sign-revide":
                continue
            for system in ("macos-15-intel", "windows-latest", "ubuntu-latest"):
                with self.subTest(workflow=workflow, job=job, system=system):
                    self.assertEqual(runner(workflow, job, opt_in, os=system), system)

    def test_other_platforms_stay_on_github(self) -> None:
        single = ("bundled-plugins", "compare", "cm6-cases")
        for workflow, job, key, *_ in self.JOBS:
            if job in single:
                continue
            for system in ("ubuntu-24.04-arm", "macos-15-intel", "windows-latest"):
                with self.subTest(workflow=workflow, job=job, system=system):
                    self.assertEqual(
                        runner(workflow, job, event(labels=("ci-fast",)), **{key: system}), system
                    )

    def test_normal_pull_requests_do_not_wait_for_an_intel_mac(self) -> None:
        text = (WORKFLOWS / "plugin-check.yml").read_text(encoding="utf-8")
        job = text.split("\n  lua-author-tools:\n", 1)[1]
        systems = re.search(r" os: >-\s*\$\{\{(.*?)\}\}", job, re.DOTALL)[1]
        for name, branch, mode, intel, windows, count in [
            ("pull_request", "feat/anything", "standard", False, False, 2),
            ("pull_request", "release/v1.0.0", "full", True, True, 4),
            ("schedule", None, "standard", True, False, 3),
            ("workflow_dispatch", None, "full", True, True, 4),
        ]:
            with self.subTest(event=name, branch=branch):
                context = event(name)
                context["github"]["head_ref"] = branch
                context["needs"] = {"scope": {"outputs": {"mode": mode}}}
                found = evaluate(systems, context)
                self.assertEqual("macos-15-intel" in found, intel)
                self.assertEqual("windows-latest" in found, windows)
                self.assertEqual(len(found), count)

    def test_windows_matrix_only_for_release_or_manual_full(self) -> None:
        for workflow, job, axis, windows in [
            ("ci.yml", "build", "target", "x86_64-pc-windows-msvc"),
            ("plugin-check.yml", "rpc-json-workbench", "os", "windows-latest"),
            ("performance.yml", "navigation", "os", "windows-latest"),
            ("installers.yml", "release-smoke", "os", "windows-latest"),
        ]:
            text = (WORKFLOWS / workflow).read_text(encoding="utf-8")
            block = re.split(r"\n  (?=\S)", text.split(f"\n  {job}:\n", 1)[1], maxsplit=1)[0]
            expression = re.search(rf" {axis}: >-\s*\$\{{\{{(.*?)\}}\}}", block, re.DOTALL)[1]
            for kind, branch, mode, expected in [
                ("pull_request", "fix/editor", "standard", False),
                ("schedule", "", "standard", False),
                ("pull_request", "release/v1.0.0", "full", True),
                ("workflow_dispatch", "", "full", True),
            ]:
                with self.subTest(workflow=workflow, event=kind, mode=mode):
                    context = event(kind)
                    context["github"]["head_ref"] = branch
                    context["needs"] = {key: {"outputs": {"mode": mode}} for key in ("scope", "plan")}
                    self.assertEqual(windows in evaluate(expression, context), expected)

    def test_performance_never_runs_on_pushes(self) -> None:
        # Its navigation replay has no rule for them.
        text = (WORKFLOWS / "performance.yml").read_text(encoding="utf-8")
        self.assertNotIn("\n  push:", text)

    def test_fast_label_only_counts_for_listed_authors(self) -> None:
        for job, warp in [("plan", "2x"), ("clippy", "8x"), ("docs", "8x"), ("gate", "2x")]:
            with self.subTest(job):
                fast = event(labels=("bug", "ci-fast"))
                self.assertEqual(
                    runner("ci.yml", job, fast), f"warp-ubuntu-latest-x64-{warp}"
                )
                for context in {**PEOPLE, **PUSH, **SCHEDULE, **OUTSIDERS}.values():
                    self.assertEqual(runner("ci.yml", job, context), "ubuntu-latest")

    def test_no_workflow_gives_outsiders_a_warpbuild_runner(self) -> None:
        matrices = [
            {"os": system, "runner": system}
            for system in ("macos-latest", "macos-15", "ubuntu-latest")
        ]
        found = 0
        for path in sorted(WORKFLOWS.glob("*.yml")):
            # Runner Sizing is started by hand and compares WarpBuild's runners.
            if path.name == "runner-sizing.yml":
                continue
            text = path.read_text(encoding="utf-8")
            self.assertNotRegex(text, r"(?m)^\s*(- |runs-on: |\w+: )['\"]?warp-")
            for expression in re.findall(r"\$\{\{(.*?)\}\}", text, re.DOTALL):
                if "'warp-" not in expression:
                    continue
                found += 1
                for name, context in {**OUTSIDERS, **PEOPLE, **PUSH, **SCHEDULE}.items():
                    for matrix in matrices:
                        with self.subTest(workflow=path.name, event=name):
                            label = evaluate(expression, {**context, "matrix": matrix})
                            self.assertNotIn("warp", label)
        self.assertGreaterEqual(found, 10)

    def test_label_of_an_unlisted_author_does_not_restart_ci(self) -> None:
        text = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
        condition = re.search(r"if: &validate >-\n(.*?)\n    runs-on", text, re.DOTALL)[1]
        group = re.search(r"event_name \}\}-\$\{\{(.*?)\}\}", text, re.DOTALL)[1]
        for author, label, restarts in [
            ("listed", "ci-fast", True),
            ("listed", "bug", False),
            ("someone", "ci-fast", False),
        ]:
            with self.subTest(author=author, label=label):
                context = event(author=author, labels=(label,))
                context["github"]["run_id"] = "this run"
                context["github"]["event"]["pull_request"]["number"] = "the PR"
                context["github"]["event"].update(action="labeled", label={"name": label})
                self.assertEqual(evaluate(condition, context), restarts)
                self.assertEqual(
                    evaluate(group, context), "the PR" if restarts else "this run"
                )


class PluginApiManifestTest(unittest.TestCase):
    def test_one_pending_version_and_stable_introductions(self) -> None:
        old = {"kind": "request", "name": "Read", "introduced": "0.1.0"}
        new = {"kind": "execute", "name": "Change", "introduced": "0.3.0"}
        released = {"version": "0.1.0", "calls": [old]}
        schema = {"version": "0.3.0", "calls": [old, new]}
        pending = {"version": "0.3.0", "symbols": ["Change"]}
        manifest = {"api_version": "0.3.0", "changes": [pending]}
        check_api(released, schema, manifest)
        check_api(schema, schema, manifest)
        with self.assertRaisesRegex(ValueError, "one manifest entry"):
            check_api(released, schema, {**manifest, "changes": [pending, {"version": "0.2.0"}]})
        with self.assertRaisesRegex(ValueError, "record new call"):
            check_api(released, {**schema, "calls": [old, {**new, "introduced": "0.1.0"}]}, manifest)
        with self.assertRaisesRegex(ValueError, "preserve released call"):
            check_api(released, {**schema, "calls": [new]}, manifest)


class CiGateTest(unittest.TestCase):
    @staticmethod
    def successful_needs(
        *, clippy: str = "success", test: str, build: str, self_check: str = "success", docs: str = "success"
    ) -> dict[str, dict[str, str]]:
        needs = {job: {"result": "success"} for job in ALWAYS_REQUIRED}
        needs["clippy"] = {"result": clippy}
        needs["self-check"] = {"result": self_check}
        needs["docs"] = {"result": docs}
        needs["test"] = {"result": test}
        needs["build"] = {"result": build}
        return needs

    def test_pull_request_gate_accepts_successful_matrix_and_skipped_build(self) -> None:
        self.assertEqual(
            gate_errors(
                event="pull_request",
                mode="full",
                needs=self.successful_needs(test="success", build="skipped"),
            ),
            [],
        )

    def test_documentation_gate_requires_the_test_job_to_be_skipped(self) -> None:
        self.assertEqual(
            gate_errors(
                event="pull_request",
                mode="docs",
                needs=self.successful_needs(
                    clippy="skipped", test="skipped", build="skipped"
                ),
            ),
            [],
        )

    def test_lean_gate_requires_linux_tests_and_clippy(self) -> None:
        needs = self.successful_needs(test="success", build="skipped", self_check="skipped", docs="skipped")
        self.assertEqual(gate_errors(event="pull_request", mode="lean", needs=needs), [])
        needs["test"] = {"result": "skipped"}
        self.assertEqual(gate_errors(event="pull_request", mode="lean", needs=needs), ["test: expected success, got skipped"])

    def test_push_gate_requires_tests_and_skips_clippy_and_builds(self) -> None:
        self.assertEqual(
            gate_errors(
                event="push",
                mode="smoke",
                needs=self.successful_needs(
                    clippy="skipped", test="success", build="skipped"
                ),
            ),
            [],
        )

    def test_nightly_and_release_pr_require_release_binaries(self) -> None:
        self.assertEqual(select_mode("schedule", [], "smoke"), "standard")
        for event, branch in [("schedule", ""), ("pull_request", "release/v1.0.0")]:
            with self.subTest(event=event):
                needs = self.successful_needs(test="success", build="skipped")
                self.assertEqual(
                    gate_errors(event=event, head_ref=branch, mode="full", needs=needs),
                    ["build: expected success, got skipped"],
                )

    def test_release_gate_rejects_reduced_scope(self) -> None:
        needs = self.successful_needs(test="success", build="success")
        self.assertEqual(
            gate_errors(event="pull_request", mode="standard", head_ref="release/v1.0.0", needs=needs),
            ["release PR: expected full validation, got standard"],
        )

    def test_release_packages_hold_every_notice(self) -> None:
        licenses = REPOSITORY_ROOT / "licenses"
        self.assertEqual({path.name for path in licenses.glob("*.txt")}, set(NOTICES))
        with tempfile.TemporaryDirectory() as directory:
            package = Path(directory)
            for notice in licenses.glob("*.txt"):
                shutil.copy(notice, package)
            self.assertEqual(notice_errors(package), [])

            (package / "wuffs.txt").unlink()
            (package / "zig-MIT.txt").write_text("something else", encoding="utf-8")
            self.assertEqual(
                notice_errors(package),
                [
                    "wuffs.txt is missing from the package",
                    "zig-MIT.txt in the package differs from licenses/zig-MIT.txt",
                ],
            )
            # A notice that nobody has cannot be missed by comparing the two.
            missing = notice_errors(package, licenses=package / "none")
            self.assertEqual(len(missing), len(NOTICES))

    def test_notices_belong_to_the_terminal_engine_in_use(self) -> None:
        lock = (REPOSITORY_ROOT / "Cargo.lock").read_text(encoding="utf-8")
        self.assertEqual(engine_errors(lock), [])
        self.assertLess(set(ENGINE_NOTICES), set(NOTICES))
        newer = 'name = "ghostty-vt-sys"\nversion = "0.10.0+ghostty-vt.1.1.0"\n'
        self.assertIn("0.10.0", engine_errors(newer)[0])

    def test_program_must_fit_the_installed_updaters(self) -> None:
        updater = (REPOSITORY_ROOT / "src/update.rs").read_text(encoding="utf-8")
        self.assertIn("const MAX_BINARY_BYTES: u64 = 128 * 1024 * 1024;", updater)
        with tempfile.TemporaryDirectory() as directory:
            program = Path(directory) / "red"
            with program.open("wb") as file:
                file.truncate(MAX_PROGRAM_BYTES)
            self.assertEqual(program_errors(program), [])
            with program.open("ab") as file:
                file.write(b"!")
            self.assertIn("could not update", program_errors(program)[0])

    def test_program_must_start_on_the_oldest_supported_glibc(self) -> None:
        listing = """
     1: 0000000000000000     0 FUNC    GLOBAL DEFAULT  UND openpty@GLIBC_2.34 (3)
     2: 0000000000000000     0 FUNC    GLOBAL DEFAULT  UND hypot@GLIBC_2.35 (4)
     3: 0000000000000000     0 FUNC    WEAK   DEFAULT  UND pidfd_spawnp@GLIBC_2.39 (5)
  0x0010:   Name: GLIBC_2.2.5  Flags: none  Version: 2
  0x0020:   Name: GLIBC_2.34  Flags: none  Version: 3
  0x0030:   Name: GLIBC_2.35  Flags: none  Version: 4
  0x0040:   Name: GLIBC_2.39  Flags: WEAK  Version: 5
"""
        errors = glibc_errors(listing)
        self.assertEqual(len(errors), 1)
        self.assertTrue(errors[0].startswith("hypot needs GLIBC_2.35,"), errors[0])
        self.assertEqual(glibc_errors(listing.replace("2.35", "2.4")), [])
        # Not a version of a function, but glibc 2.34 refuses the program all the same.
        relative = listing.replace("Name: GLIBC_2.35", "Name: GLIBC_ABI_DT_RELR")
        self.assertIn("needs GLIBC_ABI_DT_RELR", glibc_errors(relative)[0])
        self.assertEqual(len(glibc_errors("")), 1)

        packages = (REPOSITORY_ROOT / "packaging/linux/nfpm.yaml").read_text(encoding="utf-8")
        self.assertEqual(re.findall(r"(?:libc6 \(|glibc )>= ([\d.]+)", packages), ["2.34"] * 2)
        for name in ("ci.yml", "release.yml"):
            workflow = (WORKFLOWS / name).read_text(encoding="utf-8")
            self.assertIn("rockylinux:9 /red/red --self-check", workflow, name)
        # Revide has no size limit here, but its package has to start there too.
        script = (REPOSITORY_ROOT / "packaging/revide/linux.sh").read_text(encoding="utf-8")
        self.assertIn('check_release.py glibc "$program"', script)

    def test_release_builds_must_have_a_working_terminal(self) -> None:
        for name, count in [("ci.yml", 1), ("release.yml", 2)]:
            workflow = (WORKFLOWS / name).read_text(encoding="utf-8")
            checks = re.findall(r"(?:grep -Fxq|-cnotcontains) ['\"]terminal: active['\"]", workflow)
            self.assertEqual(len(checks), count, name)

    def test_manual_gate_requires_one_clippy_job(self) -> None:
        self.assertEqual(
            gate_errors(
                event="workflow_dispatch",
                mode="smoke",
                needs=self.successful_needs(test="success", build="success"),
            ),
            [],
        )

    def test_gate_reports_every_failed_or_missing_job(self) -> None:
        needs = self.successful_needs(
            clippy="skipped", test="failure", build="skipped"
        )
        needs["docs"] = {"result": "cancelled"}
        del needs["fmt"]

        self.assertEqual(
            gate_errors(event="push", mode="smoke", needs=needs),
            [
                "fmt: expected success, got missing",
                "docs: expected success, got cancelled",
                "test: expected success, got failure",
            ],
        )

    def test_main_ruleset_requires_the_workflow_gate_name(self) -> None:
        ruleset = json.loads(
            (REPOSITORY_ROOT / ".github/rulesets/main.json").read_text(
                encoding="utf-8"
            )
        )
        status_rule = next(
            rule for rule in ruleset["rules"] if rule["type"] == "required_status_checks"
        )
        contexts = {
            check["context"]
            for check in status_rule["parameters"]["required_status_checks"]
        }
        workflow = (REPOSITORY_ROOT / ".github/workflows/ci.yml").read_text(
            encoding="utf-8"
        )

        self.assertEqual(contexts, {"CI Gate"})
        # Skipped checks pass branch protection, so ignored labels need a distinct name.
        gate = workflow.split("\n  gate:\n", 1)[1]
        self.assertIn("needs.plan.result == 'skipped' && 'Ignored label' || 'CI Gate'", gate)


if __name__ == "__main__":
    unittest.main()
