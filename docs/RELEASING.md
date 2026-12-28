# Releasing Red

This document describes how to publish a Red release.

## Prerequisites

- CI is green on `main`.
- `codersauce/homebrew-tap` exists and contains a `Formula/` directory.
- The `codersauce/red` repository has an Actions secret named `HOMEBREW_TAP_TOKEN`.
- `HOMEBREW_TAP_TOKEN` can push to `codersauce/homebrew-tap`.
- The repository has a `RELEASE_PR_TOKEN` fine-grained token with repository-scoped
  Contents and Pull requests read/write permissions. This lets the release-preparation
  pull request trigger the normal CI gates.

### Revide desktop signing

Each tag build and manual release rerun packages Revide from the selected tag.
The standalone Revide workflow produces previews without Apple credentials.
All six desktop packages are covered by Red's Minisign signature on
`SHA256SUMS.txt`. The Windows installer has no Authenticode signature.

Configure these secrets in the `revide-signing` GitHub environment before tagging.
Restrict deployment to `v*` tags and the `main` branch. For a manual release,
run the Release workflow from `main` and supply the existing tag.

| Secret | Value |
| --- | --- |
| `REVIDE_P12_BASE64` | Base64 of a password-protected .p12 containing one [Developer ID Application](https://developer.apple.com/developer-id/) certificate and its private key |
| `REVIDE_P12_PASSWORD` | Export password for the .p12 |
| `REVIDE_APPLE_ID` | Apple Account email for notarization |
| `REVIDE_APP_PASSWORD` | App-specific password for that account |
| `REVIDE_TEAM_ID` | Apple Developer team ID for the certificate |

Only the dedicated Mac signing job uses this environment. Missing secrets or
failed signing, notarization, stapling or assessment stop the draft release.
The standalone preview workflow labels its Mac downloads `-adhoc.zip`.
Those builds lack Developer ID signing and notarization.

Each Mac release includes a Woodblock DMG for drag-and-drop installation
and a ZIP for manual downloads and the updater. Both contain the same
stapled app. The signing job also signs, notarizes and staples the DMG.

To preview the Finder layout locally, run these commands from the repo root
with Python 3.13 and an existing release build of Revide.app.

```sh
python3 -m venv target/dmg-env
target/dmg-env/bin/python -m pip install --only-binary=:all: --require-hashes -r packaging/revide/dmg-requirements.txt
PATH="$PWD/target/dmg-env/bin:$PATH" bash packaging/revide/dmg.sh target/release/Revide.app target/Revide-preview.dmg
open target/Revide-preview.dmg
```

### Desktop update gate

Release preparation sets both Cargo package versions and both lockfile entries
with `python3 scripts/desktop_version.py --set VERSION`. CI checks parity.
The macOS short version follows Cargo and the build offsets the major by three
to sort after legacy builds 1 and 2. Inno reads the executable's ProductVersion.

Keep the release in draft while verifying downloads. Compare the extracted
executables, Finder version and installer version against the tag. Verify the
Minisign signature and trusted comment for that tag before using any archive.
On each Mac architecture run the following from a clean checkout with the
verified ZIP and version, using the corresponding Linux tarball on Linux.

```sh
REVIDE_ARCHIVE="$archive" REVIDE_VERSION="$version" cargo test -p revide packaged_upgrade -- --ignored
```

Rehearse an upgrade from the previous version in an isolated installation.
Verify a declined quit leaves the original intact, then save and restart.
Check the workspace and version. Check a silent Windows upgrade at the same
per-user path. Publishing as latest makes the release discoverable immediately.

The desktop updater shares the release key rotation procedure below. For a
bad release, remove its latest designation, restore the previous verified
release as latest and publish a corrected higher patch. Clients reject
downgrades. For immediate recovery quit Revide and reinstall the last verified
package manually. Keep settings and session data in place.

### Release permissions and notes

The release workflow uses the repository `GITHUB_TOKEN` to create a draft
release, so `.github/workflows/release.yml` grants `contents: write` only to
the release publishing job.

`cliff.toml` generates the versioned `CHANGELOG.md` embedded in Red as an
offline fallback. `cliff.release.toml` separately generates the complete public GitHub release
changelog, including pull request authors and first-time contributors.

`release/campaign.toml` is the reviewed editorial source of truth for the GitHub
release introduction, Discord highlights, in-app release highlights, and X and
Bluesky previews. Keep its version as `next` while preparing an upcoming release;
the release-preparation workflow resolves it to the selected exact version.
Campaign stories must distinguish genuinely new features from improvements to
existing capabilities, and their order determines how users encounter them.

Preview the current campaign without choosing a release version:

```shell
python3 scripts/release_campaign.py validate
python3 scripts/release_campaign.py render --channel github
python3 scripts/release_campaign.py render --channel discord
python3 scripts/release_campaign.py render --channel x
python3 scripts/release_campaign.py render --channel bluesky
```

X and Bluesky are preview-only in release workflows: no credentials are
required, no network request is made, and nothing is published to either
service. `scripts/social_release.py` validates the rendered previews without
publishing. Its explicit `--publish` option is reserved for a separate,
deliberate invocation after the account credentials and final copy have been
reviewed; release workflows never pass that flag. Discord remains the only
automatically posted announcement.

## Release Process

1. Choose the next semantic version, for example `0.2.0`.
2. Run the **Prepare Release** workflow with the version and no `v` prefix:

   ```shell
   gh workflow run prepare-release.yml --ref main -f version=0.2.0
   ```

   The workflow generates the release changelog from Conventional Commit
   subjects, updates `Cargo.toml`, `Cargo.lock`, the release references in
   `README.md`, and the version in `release/campaign.toml`, then opens or updates
   a ready-for-review `release/v0.2.0` pull request.

3. Review the generated changelog, package version, README release link, pinned
   installer example, and release campaign. Confirm each flagship story is
   evidence-backed, accurately labeled as new or improved, and references real
   keyboard shortcuts, feature prerequisites, and supported platforms.

   In particular, full Agent edits are mediated by the editor and saved to disk.
   Exact foreground inline edits apply unsaved by default and remain undoable;
   wider or background inline changes require explicit review. Normal-mode inline
   assistance targets the enclosing function when available, while a visual
   selection preserves its exact boundaries. Detachable sessions require macOS
   or Linux, and Agent support requires an installed and authenticated Codex CLI.

   Preview every destination against the exact release version:

   ```shell
   python3 scripts/release_campaign.py validate --version 0.2.0
   python3 scripts/release_campaign.py render --all \
     --version 0.2.0 --output-dir /private/tmp/red-release-preview
   ```

   Promote or remove any "Coming in the next release" wording from the README,
   documentation, and separate website before publication. Review screenshots or
   recordings, verify that website copy matches the shipping Agent and inline
   safety behavior, and coordinate the website release update. Wait for every
   release-PR gate to pass. In particular, Clippy, the
   bundled-runtime self-check, README and campaign version checks, and the
   generated-versus-committed changelog comparison must be green.

   Run the **Nix package** workflow by hand on the release branch and wait for it
   before you create the tag. It doesn't run on pull requests that only change
   `Cargo.toml` and `Cargo.lock`.

   ```shell
   gh workflow run nix-package.yml --ref release/v0.2.0
   ```

4. Merge the release pull request and update the local `main` branch:

   ```shell
   git checkout main
   git pull --ff-only origin main
   ```

5. Create and push an annotated tag from the release merge commit:

   ```shell
   git tag -a v0.2.0 -m 'Release v0.2.0'
   git push origin v0.2.0
   ```

6. Watch the **Release** workflow in GitHub Actions. It verifies the package version
   and matching `CHANGELOG.md` section, builds four CLI archives and six Revide packages, and runs the
   extracted editor's embedded-runtime self-check on each target platform. The build
   fails if a third-party notice from `licenses/` is missing, if the program is too large
   for installed updaters (128 MiB), or if its terminal does not work. It also
   generates GitHub release notes with the reviewed campaign highlights followed
   by the complete grouped changelog, pull request authors, and a contributors
   section that identifies first-time contributors.
7. Review the draft GitHub release and confirm:
   - all four Red CLI archives are attached
   - the six `revide-*` downloads (Apple Silicon and Intel Mac DMGs and ZIPs, Linux x86_64 tarball and Windows x64 installer) match the signed checksums and expected signing status
   - `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig` are attached
   - `install.sh` and `install.ps1` are attached
   - install instructions match the release tag
   - the curated flagship stories lead the complete changelog
   - change authors, pull requests, and first-time contributors are credited correctly
8. Publish the draft release only after the announcement copy and website plan
   have been reviewed.
9. Watch the **Release** workflow run triggered by the `release.published`
   event. This updates `Formula/red.rb` in `codersauce/homebrew-tap`. The
   **Announce Discord release** workflow posts the reviewed Discord announcement
   and adds X and Bluesky previews to its job summary without posting them.
10. Verify Homebrew:

   ```shell
   brew update
   brew install codersauce/tap/red
   red --version
   ```

11. Verify the stable installers against the published release in temporary
    directories:

    ```shell
    RED_VERSION=0.2.0 RED_INSTALL_DIR="$(mktemp -d)/bin" \
      sh install/install.sh
    ```

    ```powershell
    ./install/install.ps1 -Version 0.2.0 `
      -InstallDir (Join-Path $env:TEMP "red-release-check") -NoModifyPath
    ```

    Both commands must print the expected version and end their self-check with
    `red self-check ok`.

## What the Workflow Builds

The release workflow builds:

| Target | Archive |
| --- | --- |
| `x86_64-unknown-linux-gnu` | `red-x86_64-unknown-linux-gnu.tar.gz` |
| `x86_64-apple-darwin` | `red-x86_64-apple-darwin.tar.gz` |
| `aarch64-apple-darwin` | `red-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | `red-x86_64-pc-windows-msvc.zip` |

Each archive contains the `red` binary, `README.md`, `LICENSE`,
`default_config.toml` and the third-party notices in `licenses/`. After an update of
`ghostty-vt`, compare the notices of the terminal engine and update `ENGINE` in
`scripts/check_release.py`. Runtime plugins, themes, and default config are embedded
in `red`. Agent support requires a separately installed Codex CLI 0.144.1 or
newer with a completed `codex login`, or Claude Code 2.1.322 or newer with a
completed `claude auth login`.

## Release Candidates

Prepare and review a release-candidate pull request with the full prerelease version,
then tag its merge commit. Tags containing `alpha`, `beta`, or `rc` are marked as
prereleases:

```shell
git tag -a v0.2.0-rc1 -m 'Release v0.2.0-rc1'
git push origin v0.2.0-rc1
```

## Troubleshooting

- If release creation fails, confirm the workflow job has `contents: write`.
- If release preparation cannot open a pull request or its checks do not start,
  confirm `RELEASE_PR_TOKEN` is present and has Contents and Pull requests read/write
  permissions.
- If the release workflow rejects the tag before packaging, confirm the merged
  `Cargo.toml`/`Cargo.lock` version, `CHANGELOG.md` section, and
  `release/campaign.toml` version match the tag exactly.
- If an older release announcement has no matching reviewed campaign, the Discord
  workflow safely falls back to its existing changelog-based highlights and skips
  X and Bluesky previews.
- If the Homebrew job fails at checkout, confirm `codersauce/homebrew-tap`
  exists and `HOMEBREW_TAP_TOKEN` can push to it.
- If the Homebrew formula is not updated, confirm the GitHub release was
  published. Draft releases intentionally do not update the tap.
- If `brew install` fails checksum validation, compare the formula values with
  the release `SHA256SUMS.txt`.
- If the **Sign checksums** step fails, confirm the `RED_MINISIGN_SECRET_KEY`
  repository secret holds the unencrypted minisign secret key whose public half is
  `install/release-signing.pub`. To rotate the key, add the new public key to
  `RELEASE_PUBLIC_KEYS` in `src/update.rs` and ship that release signed with the old
  key before switching the secret, so existing installations trust the new key.
- If a tag was pushed with the wrong version, delete the draft release and tag,
  fix the version, and push a new tag before publishing anything.


### Linux and downstream packages

The draft release includes x86-64 DEB and RPM packages for glibc 2.34 or
newer. They install `/usr/bin/red-editor` alongside GNU ed. Their filenames
start with `red-`, so the release signs their checksums with the other assets.
Use `packaging/linux/build.sh VERSION EXTRACTED_ARCHIVE OUTPUT_DIRECTORY`
with nFPM 2.48.0 to reproduce them from the Linux release tarball.

Revide for Linux supports glibc 2.34 too. `packaging/revide/linux.sh` checks this in
CI. If a function needs a newer version, add it to `src/glibc.rs`.

After publishing a stable release, update the Scoop manifest in
`bucket/red-editor.json` with its Windows ZIP checksum. Update
`packaging/arch/PKGBUILD` with the Linux tarball checksum, regenerate
`.SRCINFO` with `makepkg --printsrcinfo > .SRCINFO`, and publish both files to
the AUR package repository. The Nix flake reads the version and dependencies
from the current checkout.
