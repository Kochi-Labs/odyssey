#!/usr/bin/env bash
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
unset ODYSSEY_SCREEN_PAIRS
export ODYSSEY_BENCH_TOOLS=$work
printf '#!/bin/sh\nexit 0\n' > "$work/smoke-linux"
printf '#!/bin/sh\nexit "${SCREEN_MOCK:-0}"\n' > "$work/compare-launch"
chmod +x "$work/"*
run() {
    local name=$1 expected=$2 status=0; shift 2
    scripts/screen-performance.sh "$@" "$work/$name" >/dev/null 2>&1 || status=$?
    test "$status" = "$expected"
}
run same 2 /usr/bin/true /usr/bin/true
run clean 0 /usr/bin/true /usr/bin/false
test "$(wc -l <"$work/clean/status.txt")" = 5
grep -q '^Pairs per size 20,' "$work/clean/context.txt"
ODYSSEY_SCREEN_PAIRS=5 run quick 0 /usr/bin/true /usr/bin/false
grep -q '^Pairs per size 5,' "$work/quick/context.txt"
run clean 2 /usr/bin/true /usr/bin/false
SCREEN_MOCK=1 run failed 1 /usr/bin/true /usr/bin/false
test "$(wc -l <"$work/failed/status.txt")" = 5
SCREEN_MOCK=2 run incomplete 2 /usr/bin/true /usr/bin/false
test "$(wc -l <"$work/incomplete/status.txt")" = 1
echo 'Verified distinct binaries, new output, success, hold and incomplete paths.'
