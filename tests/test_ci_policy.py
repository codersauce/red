import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.check_plugin_api import check as check_api
from scripts.ci_gate import ALWAYS_REQUIRED, gate_errors
from scripts.ci_matrix import matrix_for, paths_between, select_mode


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
        "fromJSON": lambda text: JsonList(json.loads(text)),
    }
    return eval(" ".join(source.split()), {"__builtins__": {}}, functions)


def event(
    name: str = "pull_request",
    *,
    author: str = "listed",
    repository: str = REPOSITORY,
    labels: tuple[str, ...] = (),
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
        "github": {"event_name": name, "repository": REPOSITORY, "event": payload},
        "vars": {} if users is None else {"WARP_USERS": users},
        "inputs": inputs or {},
    }


OUTSIDERS = {
    "unlisted author": event(author="someone", labels=("ci-fast",)),
    "fork of a listed author": event(repository="listed/red", labels=("ci-fast",)),
    "fork": event(author="someone", repository="someone/red", labels=("ci-fast",)),
    "deleted fork": event(repository=None, labels=("ci-fast",)),
    "bot": event(author="dependabot[bot]", labels=("ci-fast",)),
    **{
        f"{name} with {users!r}": event(
            name,
            users=users,
            labels=("ci-fast",),
            inputs={"fast_intel": True, "fast_windows": True},
        )
        for name in ("pull_request", "push", "schedule", "workflow_dispatch")
        for users in (None, "", "[]")
    },
}
INSIDERS = {
    "listed author": event(),
    "listed author in other case": event(author="Also-Listed"),
    "push": event("push"),
    "schedule": event("schedule"),
    "manual run": event("workflow_dispatch"),
}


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
    def test_internal_pull_requests_keep_the_cross_platform_matrix(self) -> None:
        self.assertEqual(select_mode("pull_request", ["src/main.rs"], "full"), "full")
        matrix = matrix_for("full")["include"]
        self.assertEqual(
            [entry["name"] for entry in matrix],
            ["ubuntu-latest", "macos-latest", "windows-latest"],
        )
        self.assertEqual(
            next(entry for entry in matrix if entry["name"] == "macos-latest")[
                "warp"
            ],
            "warp-macos-latest-arm64-6x",
        )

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
        self.assertEqual(select_mode("pull_request", changed, "full"), "full")

    def test_empty_or_mixed_pull_request_diff_fails_safe(self) -> None:
        self.assertEqual(select_mode("pull_request", [], "full"), "full")
        self.assertEqual(
            select_mode("pull_request", ["docs/ci.md", ".github/workflows/ci.yml"], "full"),
            "full",
        )

    def test_pushes_use_one_linux_smoke_runner(self) -> None:
        self.assertEqual(select_mode("push", [], "full"), "smoke")
        self.assertEqual(
            matrix_for("smoke")["include"],
            [
                {
                    "name": "ubuntu-latest",
                    "standard": "ubuntu-latest",
                    "warp": "warp-ubuntu-latest-x64-8x",
                }
            ],
        )

    def test_manual_dispatch_honors_the_requested_scope(self) -> None:
        self.assertEqual(select_mode("workflow_dispatch", [], "full"), "full")
        self.assertEqual(select_mode("workflow_dispatch", [], "smoke"), "smoke")


class RunnerPolicyTest(unittest.TestCase):
    MACS = [
        ("plugin-check.yml", "rpc-json-workbench", "os", "macos-latest"),
        ("plugin-check.yml", "lua-author-tools", "os", "macos-latest"),
        ("installers.yml", "unix-fixture", "os", "macos-latest"),
        ("installers.yml", "release-smoke", "os", "macos-15"),
        ("performance.yml", "navigation", "os", "macos-latest"),
        ("nix-package.yml", "build", "runner", "macos-15"),
    ]

    def test_test_suite_uses_warpbuild_only_for_listed_users(self) -> None:
        matrix = {"warp": "warp-runner", "standard": "github-runner"}
        for contexts, expected in [(INSIDERS, "warp-runner"), (OUTSIDERS, "github-runner")]:
            for name, context in contexts.items():
                with self.subTest(name):
                    self.assertEqual(runner("ci.yml", "test", context, **matrix), expected)

    def test_apple_silicon_jobs_follow_the_same_rule(self) -> None:
        for workflow, job, key, system in self.MACS:
            warp = f"warp-{system}-arm64-6x"
            for contexts, expected in [(INSIDERS, warp), (OUTSIDERS, system)]:
                for name, context in contexts.items():
                    with self.subTest(workflow=workflow, job=job, event=name):
                        self.assertEqual(
                            runner(workflow, job, context, **{key: system}), expected
                        )

    def test_other_platforms_stay_on_github(self) -> None:
        for workflow, job, key, _ in self.MACS:
            for system in ("ubuntu-latest", "ubuntu-24.04-arm", "macos-15-intel", "windows-latest"):
                with self.subTest(workflow=workflow, job=job, system=system):
                    self.assertEqual(
                        runner(workflow, job, event(), **{key: system}), system
                    )

    def test_fast_label_only_counts_for_listed_authors(self) -> None:
        for job, warp in [("plan", "2x"), ("clippy", "8x"), ("docs", "8x"), ("gate", "2x")]:
            with self.subTest(job):
                fast = event(labels=("bug", "ci-fast"))
                self.assertEqual(
                    runner("ci.yml", job, fast), f"warp-ubuntu-latest-x64-{warp}"
                )
                for context in [*INSIDERS.values(), *OUTSIDERS.values()]:
                    self.assertEqual(runner("ci.yml", job, context), "ubuntu-latest")

    def test_no_workflow_gives_outsiders_a_warpbuild_runner(self) -> None:
        matrices = [
            {"os": system, "runner": system, "warp": "warp-runner", "standard": "github-runner"}
            for system in ("macos-latest", "macos-15")
        ]
        found = 0
        for path in sorted(WORKFLOWS.glob("*.yml")):
            # Runner Sizing is started by hand and compares WarpBuild's runners.
            if path.name == "runner-sizing.yml":
                continue
            text = path.read_text(encoding="utf-8")
            self.assertNotRegex(text, r"(?m)^\s*(- |runs-on: |\w+: )['\"]?warp-")
            for expression in re.findall(r"\$\{\{(.*?)\}\}", text, re.DOTALL):
                if "'warp-" not in expression and "matrix.warp" not in expression:
                    continue
                found += 1
                for name, context in OUTSIDERS.items():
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
        *, clippy: str = "success", test: str, build: str
    ) -> dict[str, dict[str, str]]:
        needs = {job: {"result": "success"} for job in ALWAYS_REQUIRED}
        needs["clippy"] = {"result": clippy}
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
        self.assertEqual(select_mode("schedule", [], "smoke"), "full")
        for event, branch in [("schedule", ""), ("pull_request", "release/v1.0.0")]:
            with self.subTest(event=event):
                needs = self.successful_needs(test="success", build="skipped")
                self.assertEqual(
                    gate_errors(event=event, head_ref=branch, mode="full", needs=needs),
                    ["build: expected success, got skipped"],
                )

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
