#!/bin/sh
# Run from the workspace root after building Revide.
set -eu
profile=${1:-release}
case "$profile" in debug|release) ;; *) exit 2 ;; esac
out="${CARGO_TARGET_DIR:-target}/$profile"
app="${REVIDE_APP_PATH:-$out/Revide.app}"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$out/revide" "$app/Contents/MacOS/revide"
cp images/revide/Revide.icns "$app/Contents/Resources/"
cp LICENSE licenses/*.txt "$app/Contents/Resources/"
cp packaging/revide/Info.plist "$app/Contents/"
plutil -lint "$app/Contents/Info.plist"
if [ -n "${REVIDE_SIGN_IDENTITY:-}" ]; then
    set -- --force --options runtime --entitlements packaging/revide/Revide.entitlements --timestamp -s "$REVIDE_SIGN_IDENTITY"
    if [ -n "${REVIDE_KEYCHAIN:-}" ]; then
        set -- "$@" --keychain "$REVIDE_KEYCHAIN"
    fi
    codesign "$@" "$app"
else
    codesign --force -s - "$app"
fi
codesign --verify --strict "$app"
