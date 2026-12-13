#!/bin/sh
# Exercise dlopen under the distributed app's actual signing policy.
set -eu
bin="$1/Contents/MacOS/revide"
XDG_CONFIG_HOME=$(mktemp -d)
export XDG_CONFIG_HOME
trap 'rm -rf "$XDG_CONFIG_HOME"' EXIT
mkdir "$XDG_CONFIG_HOME/red"
cp "$2" "$XDG_CONFIG_HOME/red/probe.so"
cat > "$XDG_CONFIG_HOME/red/config.toml" <<'TOML'
[languages.probe]
extensions = ["probe"]
[languages.probe.grammar]
path = "probe.so"
symbol = "tree_sitter_json"
trusted = true
TOML
if "$bin" --check-config > "$XDG_CONFIG_HOME/result" 2>&1; then
    echo "Probe library unexpectedly exported a parser" >&2
    exit 1
fi
grep -F 'native grammar does not export `tree_sitter_json`' "$XDG_CONFIG_HOME/result"
printf x >> "$XDG_CONFIG_HOME/red/probe.so"
if "$bin" --check-config > "$XDG_CONFIG_HOME/result" 2>&1; then
    echo "Replaced grammar unexpectedly accepted" >&2
    exit 1
fi
grep -F 'changed since its approval' "$XDG_CONFIG_HOME/result"
