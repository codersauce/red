#!/bin/sh
# Run from an extracted official Linux archive. Keep the managed tree private.
set -eu
cd "$(dirname "$0")"
prefix="$HOME/.local"
root="$prefix/opt/revide"
mkdir -p "$prefix/opt" "$prefix/bin" "$prefix/share/applications" "$prefix/share/icons"
for dest in "$root" "$prefix/bin/revide" "$prefix/share/applications/revide.desktop" "$prefix/share/icons/revide.svg"; do
    if [ -e "$dest" ] || [ -L "$dest" ]; then
        echo "Already exists: $dest" >&2
        exit 1
    fi
done
test -x usr/bin/revide
mkdir "$root"
cp -R usr "$root/"
printf '%s\n' 'codersauce/red:1' > "$root/.revide-install"
ln -s "$root/usr/bin/revide" "$prefix/bin/revide"
ln -s "$root/usr/share/applications/revide.desktop" "$prefix/share/applications/revide.desktop"
ln -s "$root/usr/share/icons/hicolor/scalable/apps/revide.svg" "$prefix/share/icons/revide.svg"
