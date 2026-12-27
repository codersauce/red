# CI Cost Controls

The default is fast, inexpensive validation of everyday work, with the full
cross-platform matrix reserved for release candidates and explicit full manual runs.
Windows is not tested or built automatically before release preparation.

## Validation modes

| Mode | When | Required test matrix |
| --- | --- | --- |
| `lean` | Same-repository PR by `fcoury`, at most eight changed paths, ordinary Rust source/tests/docs only, no known platform/agent/editor-engine/plugin/persistence boundary | Ubuntu |
| `standard` | Other code PRs, risky or unknown diffs, `ci-wide` label, nightly | Ubuntu + macOS |
| `docs` | Documentation-only PR (not a release PR) | No test matrix |
| `smoke` | Push to main/develop or explicit manual smoke | Ubuntu |
| `full` | `release/v*` PR or explicit full manual run | Ubuntu + macOS + Windows |

- Lean runs the full Linux workspace suite, Clippy, format, workflow tooling,
  changelog and CI Gate, not separate bundled-runtime/doc builds. Felix,
  Performance and Plugin Check use the same scope and defer on lean PRs.
  Documentation-only PRs retain their existing path-filtered checks.
- The scoped path classifier includes removed and renamed files, defaults unknown
  or broad changes to standard, and never uses PR author identity alone to skip
  core coverage. Set `ci-wide` before a push to request standard coverage regardless
  of diff, or explicitly dispatch the relevant workflow for complete checks.
- The nightly schedule runs the secondary checks plus Linux and both Mac release
  builds; Windows checks/builds are deferred to release PRs and explicit manual
  runs. Tagged publishing is unchanged. Push smoke uses GitHub-hosted Ubuntu.
- CI Gate remains the stable required check and rejects failed, canceled or
  missing required jobs and an incorrect skip. No branch protection is removed.
- Newer runs cancel older runs of the same event/reference. Security Audit remains
  enabled on dependency changes and its existing schedule.

The workspace integration tests build both `red` and `red-fff-parity`.
The keyboard and search checks reuse those binaries. Keep the integration
targets in the workspace test command when changing CI or Runner Sizing.

## Who uses WarpBuild

GitHub standard runners are the default for all PRs, pushes, nightly jobs,
and manual runs. The repository is public, so the standard compute is free.
Use paid runners only when waiting for a result justifies their cost.

The repository variable `WARP_USERS` is a JSON list of GitHub logins, for example
`["octocat"]`. If it is empty (`[]`) or missing, every regular job stays on GitHub,
even with a label or fast input.

| Run | WarpBuild |
| --- | --- |
| Same-repository PR by an author in the list **with `ci-fast`** | Selected jobs below |
| Manual run by a person in the list and **`use_warpbuild: true`** | Selected test/secondary jobs below |
| Explicit manual `fast_intel` / `fast_windows` by an allowlisted actor | Corresponding build only |
| All default PRs, pushes, scheduled runs, forks, bots and other users | None |

For a pull request, only the author and same-repository head count, not who
pushes to the branch or adds a label. `ci-fast` cannot grant paid access to a fork.
If a free Apple Silicon runner is slow to start, consider opting in for that PR
or that manual run; do not switch every routine or background job to paid hosting.

These jobs can use WarpBuild:

- CI: selected test suite platforms, and the jobs that `ci-fast` selects
- Felix conformance: both jobs
- Performance: navigation replay on Linux and Apple Silicon
- Plugin Check: plugin runtimes on Linux, and JSON-RPC workbench and packaged Lua SDK
  on Apple Silicon
- Installers: Unix fixture and latest release on Apple Silicon
- Nix package: Apple Silicon

They only check results, not how fast the machine is. The Lua callback budget and Rust
Test Performance stay on GitHub's runners because they measure time. Intel Macs stay
there too. Runner Sizing always uses WarpBuild, because it compares WarpBuild's runners.

Releases stay on GitHub's runners as well. If no free Apple silicon runner comes for
one, a person in the list can start the Release workflow by hand on `main` with the
existing tag and `use_warpbuild: true`. The Apple silicon jobs then use WarpBuild.
That includes signing Revide, so WarpBuild's machine receives the Apple signing
secrets. Cancel the waiting run first.

`scripts/ci_matrix.py` applies the rule to the test suite. The other jobs repeat it in
`runs-on`, because an expression can't call a script. `tests/test_ci_policy.py`
evaluates those expressions. Add a job there when it gets a WarpBuild runner.

`warp-macos-latest-arm64-6x` runs macOS 15, while GitHub's `macos-latest` can be
newer. Jobs that name macOS 15 use the versioned label `warp-macos-15-arm64-6x`.

## Fast CI for an active review

Apply the `ci-fast` label to a PR that can use WarpBuild (see above) to start a
replacement CI run immediately. Later pushes keep the faster runners until the label is
removed. Removing it changes the next run and leaves the current run alone.
Adding the label late repeats completed CI jobs, so apply it early when possible.

Planning, workflow lint, formatting, changelog and the gate use WarpBuild
Linux 2x. Clippy, runtime self-check and documentation use Linux 8x.
The selected scope and required checks stay the same. `ci-fast` also opts in
the selected test matrix and eligible secondary jobs on subsequent pushes.
Secondary workflows are not restarted by the label event alone.
For other PRs the label does nothing. Other labels leave the active run alone
and must never report a skipped check named `CI Gate`.

On a `release/v*` PR, `ci-fast` also cross-compiles the Intel macOS binary
on a 12-core Apple Silicon WarpBuild runner. CI verifies the x86_64
architecture before uploading `red-x86_64-apple-darwin`. To test this route
manually, select `fast_intel` when dispatching CI. Nightly CI, ordinary
release PRs, default manual runs and the publishing workflow still build
the Intel binary on native Intel hardware.

The same label on a release PR builds `red-x86_64-pc-windows-msvc` on
a 32-core WarpBuild Windows runner. Select `fast_windows` on manual CI
runs to opt in independently of `fast_intel`. Other Windows release builds,
including publishing, continue to use `windows-latest`.

## Secondary checks and caches

Felix conformance runs for editor, input, dependency, fixture and test changes.
Nix checks Linux x64 on PRs that change the Nix files, and adds ARM Linux and macOS
nightly, on tags and on manual runs. PRs that only change Cargo's files don't run it,
so run it by hand before a release (see [Releasing](RELEASING.md)).
Performance runs the Lua budget and Linux navigation replay on relevant PRs.
Plugin Check tests the packaged Lua SDK on an Intel Mac nightly, on manual runs and
on `release/v*` PRs. On other PRs it would be the last job to finish, so a problem
that only happens on Intel Macs shows up the next morning. Performance and Plugin
Check skip the duplicate push run. All four workflows cancel superseded PR
runs. The secondary checks run on their existing schedules; the Windows leg
is reserved for release preparation and deliberate manual dispatch.

Only `main` writes Rust caches in these workflows and CI. Nightly CI seeds
macOS test dependencies, and push smoke tests refresh Linux. Release or explicit
manual full CI validates Windows; use manual full on main to seed its cache.
The Windows test suite and release builds use a relative `target` cache path because
GitHub and WarpBuild use different checkout drives. When investigating a miss,
compare the logged cache paths as well as the key. GitHub uses the paths
and compression method to determine the cache version.

When reviewing results, compare cache restore and upload time along with
compile time. Track time to CI Gate separately from total runner-minutes.

## Test runners

When explicitly opting in, the Linux test runner is `warp-ubuntu-latest-x64-8x`; standard PRs
may also use `warp-macos-latest-arm64-6x`. Windows is release-only (or
explicit full manual validation), using the existing 32x runner for eligible
reviewers. A paired benchmark remains required before downsizing it.

## Runner sizing benchmark

Run **Runner Sizing** manually and explicitly confirm the paid benchmark. It
launches three clean replicas on each runner in the selected pair:

- Ubuntu: 32x versus 8x
- macOS: 12x versus 6x
- Windows: 32x versus 16x

Compare billed cost, p90 duration, CPU, memory, and failures in WarpBuild
Reports. Keep the smaller runner only when its cost per successful run falls.
Windows must also show safe memory headroom; the initial 32x sample was already
near its reported memory ceiling.

The August 24, 2026 macOS benchmark completed all three replicas on both runner
sizes. The 12x replicas took 1:26-1:37 and cost $0.96 in total; the 6x replicas
took 1:45-3:04 and cost $0.64 in total. The slow 6x replica spent 78 seconds
restoring the cache rather than running tests, while the other two replicas
finished in 1:45 with roughly 53% memory use. Based on that result, normal
macOS validation uses 6x. Re-run the paired benchmark and revert to 12x if the
rolling p90 reaches four billed minutes, platform-only failures increase, or
cost per successful macOS job is no longer below the 12x baseline.

## Main branch ruleset

After a pull request containing `CI Gate` has run successfully, import
`.github/rulesets/main.json` at **Settings -> Rules -> Rulesets -> New ruleset
-> Import a ruleset**. Review it before creation. The ruleset:

- requires changes to reach `main` through a pull request;
- requires the `CI Gate` check;
- requires the checked commit to include the latest `main`;
- blocks deletion and force pushes.

Do not activate the ruleset before `CI Gate` exists on the default branch, or
future pull requests will wait for a check that GitHub has not seen yet.

## WarpBuild budget

In WarpBuild billing settings, set alerts at 50%, 75%, and 90% of the agreed
monthly budget. The initial target is $250 per month. Enable a $250 hard limit
only after confirming who can raise it and how WarpBuild handles jobs that are
already running when the limit is reached.

Review the first seven days after rollout using cost per merged pull request,
job count, billed minutes, p90 duration, cancellations, and platform-only
failures. Roll back an individual runner change when reliability falls or cost
per successful run rises.
