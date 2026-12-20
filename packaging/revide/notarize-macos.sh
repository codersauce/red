#!/bin/sh
# Run explicitly on a signing machine with a configured notarytool keychain profile.
set -eu
: "${REVIDE_NOTARY_PROFILE:?Set REVIDE_NOTARY_PROFILE to a notarytool profile}"
: "${REVIDE_SIGN_IDENTITY:?Set REVIDE_SIGN_IDENTITY to a Developer ID application identity}"
out="${CARGO_TARGET_DIR:-target}/release"
app="${REVIDE_APP_PATH:-$out/Revide.app}"
sh packaging/revide/macos.sh release
archive="$out/Revide-macOS.zip"
ditto -c -k --keepParent "$app" "$archive"
set -- --keychain-profile "$REVIDE_NOTARY_PROFILE"
if [ -n "${REVIDE_KEYCHAIN:-}" ]; then
    set -- "$@" --keychain "$REVIDE_KEYCHAIN"
fi
xcrun notarytool submit "$archive" "$@" --wait
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute "$app"
rm -f "$archive"
ditto -c -k --keepParent "$app" "$archive"

# Both downloads contain the same stapled app. Sign and notarize the
# outer disk image separately so Gatekeeper can assess it offline too.
dmg="$out/Revide-macOS.dmg"
bash packaging/revide/dmg.sh "$app" "$dmg"
codesign --timestamp --sign "$REVIDE_SIGN_IDENTITY" "$dmg"
xcrun notarytool submit "$dmg" "$@" --wait
xcrun stapler staple "$dmg"
codesign --verify --strict "$dmg"
xcrun stapler validate "$dmg"
spctl --assess --type open --context context:primary-signature "$dmg"
