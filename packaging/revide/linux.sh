#!/bin/sh
# Stage a relocatable directory. Does not change desktop defaults.
set -eu
prefix=${1:-target/revide-linux/usr}
icons="$prefix/share/icons/hicolor"
program="${CARGO_TARGET_DIR:-target}/release/revide"
# A package for others must start on older systems. Your own build only has to start here.
if [ -n "${CI:-}" ]; then
    python3 scripts/check_release.py glibc "$program"
fi
mkdir -p "$prefix/bin" "$prefix/share/applications" "$icons/scalable/apps"
install -m 755 "$program" "$prefix/bin/revide"
for n in 16 24 32 48 64 96 128 256 512 1024; do
    mkdir -p "$icons/${n}x${n}/apps"
    install -m 644 "images/revide/revide-$n.png" "$icons/${n}x${n}/apps/revide.png"
done
install -m 644 images/revide/revide.svg "$icons/scalable/apps/revide.svg"
install -m 644 packaging/revide/revide.desktop "$prefix/share/applications/revide.desktop"
mkdir -p "$prefix/share/doc/revide"
install -m 644 LICENSE licenses/*.txt "$prefix/share/doc/revide/"
