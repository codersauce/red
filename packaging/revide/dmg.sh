#!/bin/bash
# Run from the repository root with dmgbuild on PATH.
set -euo pipefail
app=${1:?expected path to Revide.app}
output=${2:?expected output DMG path}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Finder uses the background's logical size. Include both Retina and 1x.
sips -z 344 640 packaging/revide/woodblock.png --out "$tmp/paper.png" >/dev/null
sips -z 688 1280 packaging/revide/woodblock.png --out "$tmp/paper@2x.png" >/dev/null
dmgbuild -s packaging/revide/dmg.py -Dapp="$app" -Dbackground="$tmp/paper.png" Revide "$output"
