#!/bin/sh
set -eu

repository_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
temporary_root=$(mktemp -d "${TMPDIR:-/tmp}/husk-standalone.XXXXXX")
trap 'rm -rf "$temporary_root"' EXIT HUP INT TERM

mkdir -p "$temporary_root/crates"
cp -R "$repository_root/tools/husk-standalone/smoke" "$temporary_root/smoke"
cp -R "$repository_root/crates/husk" "$repository_root"/crates/husk-* "$temporary_root/crates/"
cp "$repository_root/Cargo.lock" "$temporary_root/Cargo.lock"
{
    cat <<'TOML'
[workspace]
members = ["crates/*", "smoke"]
TOML
    # Preserve the package defaults and dependency specifications from the real workspace.
    awk '
        /^[[:space:]]*\[/ {
            workspace = /^[[:space:]]*\[workspace\]/
            keep = /^[[:space:]]*\[workspace\.(package|dependencies)(\.|\])/
        }
        keep || (workspace && /^[[:space:]]*resolver[[:space:]]*=/)
    ' "$repository_root/Cargo.toml"
} > "$temporary_root/Cargo.toml"

CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repository_root/target/husk-standalone}" \
    cargo check --manifest-path "$temporary_root/Cargo.toml" --workspace --all-features

CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repository_root/target/husk-standalone}" \
    cargo run --quiet --manifest-path "$temporary_root/Cargo.toml" \
    --package husk-standalone-smoke
