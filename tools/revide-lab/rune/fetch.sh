#!/bin/sh
# Fetch just the pinned Rune workspace metadata and crates into Red's ignored target/.
set -eu
revision=a1724dc01d01bfcdf078fa5d7e5c535223f7d986
cd "$(dirname "$0")/../../.."
base=target/lab
dest=$base/rune-src
if test -e "$dest"; then
    if test "$(cat "$dest/.revide-revision" 2>/dev/null || true)" = "$revision"; then
        exit 0
    fi
    echo "Refusing to overwrite another checkout at $dest" >&2
    exit 1
fi
mkdir -p "$base"
scratch=$(mktemp -d "$base/rune-fetch.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
curl -fsSL "https://codeload.github.com/anomalyco/rune/tar.gz/$revision" -o "$scratch/source.tar.gz"
tar -xzf "$scratch/source.tar.gz" -C "$scratch" "rune-$revision/Cargo.toml" "rune-$revision/crates" "rune-$revision/LICENSE"
printf '%s\n' "$revision" > "$scratch/rune-$revision/.revide-revision"
mv "$scratch/rune-$revision" "$dest"
