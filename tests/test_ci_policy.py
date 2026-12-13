import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.check_plugin_api import check as check_api
from scripts.ci_gate import ALWAYS_REQUIRED, gate_errors
from scripts.ci_matrix import matrix_for, paths_between, select_mode


REPOSITORY_ROOT = Path(__file__).resolve().parents[1]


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
