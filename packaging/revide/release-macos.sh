#!/bin/bash
# Run on a disposable GitHub-hosted Mac after the release build.
set -euo pipefail
: "${ASSET:?}" "${RUNNER_TEMP:?}"

: "${REVIDE_P12_BASE64:?}" "${REVIDE_P12_PASSWORD:?}" "${REVIDE_APPLE_ID:?}"
: "${REVIDE_APP_PASSWORD:?}" "${REVIDE_TEAM_ID:?}"
umask 077
dir=$(mktemp -d "$RUNNER_TEMP/revide.XXXXXX")
keychain="$dir/signing.keychain-db"
trap 'security delete-keychain "$keychain" || true; rm -rf "$dir"' EXIT
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$password" "$keychain"
printf '%s' "$REVIDE_P12_BASE64" | base64 -D > "$dir/identity.p12"
security import "$dir/identity.p12" -k "$keychain" -P "$REVIDE_P12_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null

# Hosted runners also resolve the signing key through the user search list.
security list-keychains -d user -s "$keychain" /Library/Keychains/System.keychain
security default-keychain -d user -s "$keychain"
identity=$(security find-identity -v -p codesigning "$keychain" |
    awk '/"Developer ID Application:/ {print $2}')
[[ "$identity" =~ ^[A-F0-9]{40}$ ]] || { echo "Expected one Developer ID Application identity" >&2; exit 1; }
export REVIDE_SIGN_IDENTITY="$identity" REVIDE_NOTARY_PROFILE=revide REVIDE_KEYCHAIN="$keychain"
xcrun notarytool store-credentials "$REVIDE_NOTARY_PROFILE" --keychain "$keychain" \
    --apple-id "$REVIDE_APPLE_ID" --password "$REVIDE_APP_PASSWORD" --team-id "$REVIDE_TEAM_ID"
unset REVIDE_P12_BASE64 REVIDE_P12_PASSWORD REVIDE_APPLE_ID REVIDE_APP_PASSWORD REVIDE_TEAM_ID
sh packaging/revide/notarize-macos.sh
# Do not fetch or run third-party fixture code in the signing job. A library
# without a grammar export must reach symbol lookup, beyond library validation.
printf 'void probe(void) {}\n' | cc -arch arm64 -arch x86_64 -dynamiclib -x c - -o "$dir/probe.so"
sh packaging/revide/check-grammar.sh target/release/Revide.app "$dir/probe.so"
mv target/release/Revide-macOS.zip "target/$ASSET.zip"
mv target/release/Revide-macOS.dmg "target/$ASSET.dmg"
