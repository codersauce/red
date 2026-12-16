#!/bin/sh
# Build each native client independently, outside Red's Cargo workspace.
set -eu
cd "$(dirname "$0")/../.."
out="$PWD/target/lab"
python3 tools/revide-lab/shared/build.py
sh tools/revide-lab/rune/fetch.sh
for client in gpui rune gpui-current; do
    dir="$out/$client-target"
    if [ "$client" = gpui-current ]; then
        cargo +1.100.0 build --manifest-path "tools/revide-lab/$client/Cargo.toml" --target-dir "$dir" --locked --release
    else
        cargo build --manifest-path "tools/revide-lab/$client/Cargo.toml" --target-dir "$dir" --locked --release
    fi
    cp "$dir/release/revide-$client" "$out/"
done
python3 tools/revide-lab/product.py --build
