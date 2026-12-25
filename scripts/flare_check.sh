#!/bin/sh
# Asks the real Flare one question many times, four at once, and prints how often it did
# the right thing and how long that took. By hand only: it uses your own agent login.
#
#   scripts/flare_check.sh claude
#   scripts/flare_check.sh codex luna 20 "go to line 12" "Line 12"
#
# The last argument is a text that Red shows when the answer was right.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
    claude | codex) ;;
    *) echo "usage: $0 claude|codex [model] [count] [question] [expected text]" >&2; exit 2 ;;
esac
FLARE_AGENT=$1
FLARE_MODEL=${2:-}
FLARE_COUNT=${3:-140}
FLARE_QUESTION=${4:-quit without saving, please}
FLARE_EXPECTED=${5:-Force quit}
export FLARE_AGENT FLARE_MODEL FLARE_COUNT FLARE_QUESTION FLARE_EXPECTED
exec cargo test --quiet --lib --features terminal the_real_model_does -- --ignored --nocapture
