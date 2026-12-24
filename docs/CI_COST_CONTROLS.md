# CI Cost Controls

Red keeps cross-platform pull request coverage while avoiding a second paid
three-platform test matrix after every merge.

## Validation modes

- Pull requests run Ubuntu, macOS, and Windows tests. Documentation-only pull
  requests skip the paid test matrix. Path collection includes deleted files and both
  sides of renamed files. Each selected runner tests Red and its workspace search crate.
- Pushes to `main` or `develop` run one Ubuntu smoke suite and skip release
  builds. Nightly CI runs all three test platforms. Nightly runs, manual runs
  and `release/v*` pull requests must build all three release binaries.
- Manual CI runs can select either the full matrix or the smoke suite.
- Clippy runs once on Ubuntu for code pull requests, nightly runs
  and manual runs. It is skipped for documentation-only pull requests and post-merge pushes.
- Newer CI runs cancel older runs of the same event on the same branch or PR.
- `CI Gate` is the stable terminal check for branch rules. It fails unless all
  jobs required by the selected mode reach their expected conclusions.

The workspace integration tests build both `red` and `red-fff-parity`.
The keyboard and search checks reuse those binaries. Keep the integration
targets in the workspace test command when changing CI or Runner Sizing.

## Who uses WarpBuild

The repository variable `WARP_USERS` is a JSON list of GitHub logins, for example
`["octocat"]`. A pull request uses WarpBuild only if its branch is in this
repository and its author is in the list. Forks, bots and all other authors use
GitHub's runners. Who pushes to the branch or adds a label doesn't matter.

Pushes, scheduled runs and manual runs use WarpBuild while the list isn't empty.
Set the variable to `[]` or delete it to move everything back to GitHub's runners.
Runner Sizing is the exception, because it compares WarpBuild's runners.

GitHub's expressions can't share this rule between workflows, so each job that
can use WarpBuild repeats it. `tests/test_ci_policy.py` evaluates the expressions
in the workflow files. Add a job there when it gets a WarpBuild runner.

These Apple Silicon jobs follow the rule along with the test suite:

- Plugin Check: JSON-RPC workbench and packaged Lua SDK
- Installers: Unix fixture and latest release
- Performance: navigation replay
- Nix package

They only check results, not how fast the Mac is. Rust Test Performance stays on
GitHub's runners because its result is the time it measures. Intel Macs stay there
too, and so do the release and Revide workflows.

`warp-macos-latest-arm64-6x` runs macOS 15, while GitHub's `macos-latest` can be
newer. Jobs that name macOS 15 use the versioned label `warp-macos-15-arm64-6x`.

## Fast CI for an active review

Apply the `ci-fast` label to a PR that can use WarpBuild (see above) to start a
replacement CI run immediately. Later pushes keep the faster runners until the label is
removed. Removing it changes the next run and leaves the current run alone.
Adding the label late repeats completed CI jobs, so apply it early when possible.

Planning, workflow lint, formatting, changelog and the gate use WarpBuild
Linux 2x. Clippy, runtime self-check and documentation use Linux 8x.
The test matrix, required checks and secondary workflows stay the same.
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
Nix checks Linux x64 on relevant PRs and adds ARM Linux and macOS on tags.
Performance runs the Lua budget and Linux navigation replay on relevant PRs.
Plugin Check keeps its full matrix on matching PRs. Performance and Plugin
Check skip the duplicate push run. All four workflows cancel superseded PR
runs and run their full matrices nightly and on manual dispatch.

Only `main` writes Rust caches in these workflows and CI. Nightly CI seeds
Windows and macOS test dependencies, and push smoke tests refresh Linux.
Windows release builds use a relative `target` cache path because GitHub
and WarpBuild use different checkout drives. When investigating a miss,
compare the logged cache paths as well as the key. GitHub uses the paths
and compression method to determine the cache version.

When reviewing results, compare cache restore and upload time along with
compile time. Track time to CI Gate separately from total runner-minutes.

## Test runners

The normal test runners are `warp-ubuntu-latest-x64-8x` and
`warp-macos-latest-arm64-6x`. Windows remains on 32x until a paired benchmark
demonstrates that its smaller candidate reduces billed cost without hurting
reliability or memory headroom.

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
