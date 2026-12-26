---
title: "CI And Validation"
summary: "Red's validation surface combines GitHub Actions jobs for tests, clippy, formatting, runtime self-check, plugin checks, performance, installers, security audit, nightly Rust, and release archives with the local clippy policy in AGENTS.md."
topics: [reference, validation, ci, release]
sources:
  - id: ci
    type: file
    path: .github/workflows/ci.yml
  - id: main-ruleset
    type: file
    path: .github/rulesets/main.json
  - id: ci-matrix
    type: file
    path: scripts/ci_matrix.py
  - id: ci-gate
    type: file
    path: scripts/ci_gate.py
  - id: ci-cost-controls
    type: file
    path: docs/CI_COST_CONTROLS.md
  - id: plugin-check
    type: file
    path: .github/workflows/plugin-check.yml
  - id: nightly
    type: file
    path: .github/workflows/nightly.yml
  - id: performance
    type: file
    path: .github/workflows/performance.yml
  - id: test-performance
    type: file
    path: .github/workflows/test-performance.yml
  - id: runner-sizing
    type: file
    path: .github/workflows/runner-sizing.yml
  - id: keyboard-protocol
    type: file
    path: scripts/test_keyboard_protocol.py
  - id: release
    type: file
    path: .github/workflows/release.yml
  - id: prepare-release
    type: file
    path: .github/workflows/prepare-release.yml
  - id: announce-discord
    type: file
    path: .github/workflows/announce-discord.yml
  - id: claude
    type: file
    path: .github/workflows/claude.yml
  - id: installers
    type: file
    path: .github/workflows/installers.yml
  - id: security-audit
    type: file
    path: .github/workflows/security-audit.yml
  - id: agents
    type: file
    path: AGENTS.md
  - id: pr-344-trigger-diagnosis
    type: conversation
    path: /Users/fcoury/.codex/sessions/2026/08/24/rollout-2026-08-24T20-33-04-01a0361e-d26f-7740-9ac1-d9b12eb81cb7.jsonl
---

Red's validation contract spans local commands and GitHub Actions workflows. CI
runs workflow lint, cross-platform tests, clippy with warnings denied,
formatting, the bundled runtime self-check, documentation checks, and
changelog checks [@ci]. Separate workflows validate bundled Husk plugins, run
a deterministic performance gate, test installers, audit Rust dependencies,
test nightly Rust, benchmark test runners on demand, build and smoke-test
release archives, publish draft GitHub releases, and update the Homebrew tap
after a release is published [@plugin-check] [@performance] [@installers]
[@security-audit] [@nightly] [@test-performance] [@release]. For runtime context,
the bundled self-check is also part of the
[runtime assets](../../architecture/runtime/runtime-assets) area.

Three current workflows are adjacent automation rather than ordinary validation
gates. `Prepare Release` is a manual release-preparation workflow, `Announce
Discord release` posts or previews release announcements after publication, and
`Claude Code` runs only when GitHub issue or review text mentions `@claude`
[@prepare-release] [@announce-discord] [@claude]. Use [Release Red](../../guides/releases/release-red)
and [Release Campaign](../releases/release-campaign) for the release and
announcement procedures instead of treating those workflows as local validation
commands.

## Local Policy

`AGENTS.md` requires `cargo clippy --all-targets --all-features -- -D warnings` before pushing Rust changes and requires every warning or error to be fixed [@agents]. It also says PR work must follow `.agents/skills/good-pr/SKILL.md`, including repository-specific PR publishing defaults [@agents].

The local clippy command matches the CI clippy job. CI runs it once on
GitHub-hosted Ubuntu for code pull requests and manual runs, skips it for
documentation-only pull requests, and skips it after post-merge pushes
[@ci] [@ci-cost-controls].

## Main CI Workflow

The main CI workflow runs on pushes and pull requests targeting `main` or
`develop`, and it can also be started manually with `workflow_dispatch` [@ci].
Its `plan` job calls `scripts/ci_matrix.py` to choose a validation mode:
small same-repository PRs by Felipe use `lean` (Ubuntu only), other code PRs
and nightly CI use `standard` (Ubuntu and macOS); documentation-only PRs
skip the test job. `release/v*` PRs and explicit full manual runs include
Windows. Pushes use one Ubuntu smoke runner; manual runs choose full or smoke [@ci] [@ci-matrix]. Its global environment enables
colored Cargo output, `RUST_BACKTRACE=1`, and line-table-only development and
test debug information. Validation jobs share toolchain-aware Rust caches by
operating system; release builds use separate target-specific caches [@ci].

| Job | Main checks |
| --- | --- |
| `workflow-lint` | Validates GitHub Actions workflows, checks the README release version, validates the main-branch ruleset recipe that requires `CI Gate`, validates the reviewed release campaign, and runs release-campaign, Discord announcement, social-release, and test-tooling unit tests [@ci] [@main-ruleset]. |
| `test` | Runs `cargo test --locked --workspace --exclude 'husk*' --all-targets --all-features --verbose` with stable Rust on the platforms selected by the plan; then checks the bundled content search fixtures and runs the vendored Crossterm keyboard decoder tests and, outside Windows, builds `red` and exercises the terminal keyboard protocol in a Unix PTY [@ci] [@keyboard-protocol]. |
| `clippy` | Denies every all-target, all-feature clippy warning on Ubuntu for code pull requests and manual runs; post-merge pushes and documentation-only pull requests skip it [@ci]. |
| `fmt` | Runs `cargo fmt --all -- --check` [@ci]. |
| `self-check` | Runs `cargo run --locked -- --self-check` to initialize and validate bundled runtime state; skips lean mode [@ci]. |
| `changelog` | Validates `cliff.toml`, and on `release/v*` PRs regenerates and diffs release changelog content against `CHANGELOG.md` [@ci]. |
| `build` | Builds Linux and Mac release binaries on schedule/dispatch, plus Windows on release PRs and full manual dispatch [@ci]. |
| `docs` | Builds workspace API documentation, discovers packages with runnable Rust examples before doctesting them without default features, and validates Markdown links; skips lean mode [@ci]. |

`scripts/ci_matrix.py` also gives each paid test job its runner. Pull requests from
this repository use WarpBuild if their author is in the repository variable
`WARP_USERS`, and manual runs do if the person who starts them is. While the list is
not empty, scheduled runs use WarpBuild only for macOS. Post-merge Linux smoke
runs on GitHub. Everything else, including forks and bots, runs on GitHub's runners
[@ci-matrix]. The current paid runner labels are `warp-ubuntu-latest-x64-8x`,
`warp-macos-latest-arm64-6x`, and `warp-windows-latest-x64-32x`; the labels on GitHub
are `ubuntu-latest`, `macos-latest`, and `windows-latest` [@ci-matrix]. Jobs of Felix
conformance, Plugin Check, Installers, Performance, and Nix package follow the same
rule [@ci-cost-controls]. The non-test CI jobs named `Plan validation`, `Workflow lint`,
`Rustfmt`, `Bundled Runtime Self-Check`, `Changelog`, `Documentation`, and
`CI Gate` run on GitHub-hosted `ubuntu-latest` rather than WarpBuild runners
[@ci].

The CI cost-control runbook treats `CI Gate` as the stable branch-protection
check, and the checked-in main-branch ruleset requires `CI Gate` as the only
required status check while also requiring pull requests, strict branch updates,
and blocking deletion or force pushes [@ci-cost-controls] [@main-ruleset]. It
says runner-size changes should be kept only when cost per successful run falls
without reliability or memory regressions [@ci-cost-controls]. Its
August 2026 macOS benchmark kept three successful 6x replicas cheaper than
three 12x replicas even with one slow cache-restore outlier, and it names
four-minute rolling p90, platform-only failures, or worse cost per successful
macOS job as reasons to revert to 12x [@ci-cost-controls].

If a pull request has no `CI` workflow run or `CI` check suite for its head
commit, the matrix selector did not run. Documentation-only classification is
not silent: `Plan validation`, `Workflow lint`, `Rustfmt`, `Bundled Runtime Self-Check`, `Changelog`, `Documentation`, and
`CI Gate` still appear while `test` and `clippy` are expected to skip [@ci] [@ci-gate]. A separate
path-filtered workflow such as `Husk Plugin Check` can appear independently, so
its presence does not prove the main CI workflow was triggered [@plugin-check].
In that state, inspect workflow enablement and GitHub trigger delivery first;
rebase or otherwise synchronize the branch to emit a fresh pull-request event
before changing `scripts/ci_matrix.py` [@pr-344-trigger-diagnosis].

## Plugin Check Workflow

The Husk Plugin Check workflow is path-filtered to plugin, Husk, asset, configuration, self-check, and example changes [@plugin-check]. It runs on push and pull request events when those paths change [@plugin-check].

The `bundled-plugins` job runs Husk and plugin runtime test filters in one
root-package invocation, then runs
`cargo test --locked -p 'husk*' --all-features --tests` to cover every
Husk workspace crate. The standalone smoke build reconstructs the Husk workspace with the production dependency specifications. It executes locked Husk CLI tests for bundled `git_core`
and `neotree_core` plugins, validates example plugin metadata with
`python3 -m json.tool`, and initializes the bundled runtime with
`cargo run --all-features -- --self-check` [@plugin-check].

## Performance And Runner Benchmarks

The path-filtered Performance workflow runs the release-mode
`plugin_cursor_bench` example with `--assert` as a deterministic performance
gate [@performance]. The separate manually dispatched Rust Test Performance
workflow compares `cargo test` and `cargo-nextest` on Linux, macOS, or Windows,
records Cargo build timings and JSON results, uploads optional nextest JUnit
reports, and supports explicit `sccache` and Linux `mold` experiments
[@test-performance]. Normal validation keeps `cargo test` as its default
because separate nextest processes are slower for Red's many short tests.

Runner sizing is a separate paid benchmark workflow rather than a normal CI
gate. It runs only when `confirm_paid_benchmark` is set, selects one platform's
baseline and candidate WarpBuild labels, runs three replicas per label, and
uses the same Rust test plus keyboard validation steps as the main paid test
job [@runner-sizing]. The cost-control runbook requires comparing billed cost,
p90 duration, CPU, memory, and failures before keeping a smaller runner
[@ci-cost-controls].

## Installer And Security Workflows

The Installers workflow is path-filtered to installer scripts, installer tests,
the installer workflow, and release-facing documentation or workflow changes on
pull requests; pushes trigger it for installer files, installer tests, or the
installer workflow itself [@installers]. It lint-checks the shell and
PowerShell installers, runs Unix installer fixtures on Ubuntu and macOS, and
installs the latest release on Ubuntu, macOS Intel, macOS Apple Silicon, and
Windows [@installers].

The Security Audit workflow runs on dependency and audit-workflow changes,
weekly, and manually [@security-audit]. It uses `rustsec/audit-check` on
Ubuntu and writes check results with the repository `GITHUB_TOKEN`
[@security-audit].

## Nightly Rust Workflow

The Nightly Rust workflow runs on a scheduled Monday cron and can be started
manually [@nightly]. It installs the nightly toolchain
on Ubuntu, restores a toolchain-aware Rust cache, and runs the same
all-target, all-feature test command used by the main CI test job [@nightly].

## Release Workflow

The Release workflow runs for `v*` tag pushes, manual dispatch with an existing
tag name, and published release events [@release]. For tag and manual runs, it
restores target-specific Rust caches and builds release binaries for Linux
x86_64, macOS Intel, macOS Apple Silicon, and Windows x86_64, with `RUSTFLAGS`
remapping the workspace path to `/red` [@release].

The smoke job downloads each archive, extracts it, runs `--self-check`, requires the final line to be `red self-check ok`, fails if plugin health output reports pending, disabled, quarantined, reload-rejected, or error states or if `terminal: active` is absent, and checks that the binary does not contain the GitHub workspace path [@release]. The publish job downloads archives, adds installer scripts, verifies the package version and committed changelog, regenerates the changelog with git-cliff, generates SHA-256 sums, writes release notes, and creates or updates a draft release before uploading artifacts [@release].

When a GitHub release is published, the `homebrew` job requires `HOMEBREW_TAP_TOKEN`, downloads release assets and checksums, checks out `codersauce/homebrew-tap`, writes `Formula/red.rb`, and commits and pushes the formula if it changed [@release].

## Related Pages

Use [Build, Test, And Validate](../../guides/development/build-test-and-validate) for the local maintainer workflow, [Release Red](../../guides/releases/release-red) for release operations, [Release Campaign](../releases/release-campaign) for the reviewed campaign manifest and social-preview boundary, [Performance Checks](../../guides/performance/performance-checks) for benchmark procedures, and [Self Check](../runtime/self-check) for the runtime diagnostic that CI and release smoke tests exercise.
