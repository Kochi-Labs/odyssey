#!/usr/bin/env bash
# Screen two frozen executables on the same Linux session. Preserve failures
# and every raw sample. A successful screen still needs independent trials.
set -euo pipefail
trap 'exit 2' ERR
if [[ $# -lt 3 || $# -gt 4 || ( ${4:-} != "" && $4 != --battery ) ]]; then
    echo 'Usage: scripts/screen-performance.sh BASELINE CANDIDATE NEW_DIRECTORY [--battery]' >&2
    exit 2
fi
before=$(realpath "$1")
after=$(realpath "$2")
tools=${ODYSSEY_BENCH_TOOLS:-${CARGO_TARGET_DIR:-target}/release/examples}
for exe in "$before" "$after" "$tools/smoke-linux" "$tools/compare-launch"; do
    [[ -f $exe && -x $exe ]] || { echo "Missing executable: $exe" >&2; exit 2; }
done
if cmp -s "$before" "$after"; then
    echo "Both binaries are identical. Check the build directories." >&2
    exit 2
fi
pairs=${ODYSSEY_SCREEN_PAIRS:-10}
[[ $pairs =~ ^[1-9][0-9]*$ ]] || { echo 'Expected a positive pair count' >&2; exit 2; }
umask 077
mkdir -- "$3"
out=$(realpath "$3")
power=()
if [[ ${4:-} == --battery ]]; then power+=(--battery); fi
{
    date -u
    uname -srmo
    rustc --version
    pkg-config --modversion gtk4
    git rev-parse HEAD
    git status --short --untracked-files=no
    sha256sum "$before" "$after" "$tools/compare-launch" "$tools/smoke-linux"
    printf 'Pairs per size %s, power %s\n' "$pairs" "${4:-unrestricted}"
} >"$out/context.txt"
status=0
run() {
    local name=$1 code=0
    shift
    "$@" >"$out/$name.stdout" 2>"$out/$name.stderr" || code=$?
    printf '%s %d\n' "$name" "$code" | tee -a "$out/status.txt"
    if (( code != 0 )); then
        if (( code > 1 )) || [[ $name != paired && $name != million ]]; then
            status=2
        elif (( status == 0 )); then
            status=1
        fi
    fi
}
run paired "$tools/compare-launch" "$before" "$after" --ready-desktop "${power[@]}" \
    --pairs "$pairs" --max-load-ms 200 --max-cpu-ms 150 --max-settled-cpu-ms 150 \
    --max-rss-mib 50 --output "$out/paired.jsonl"
# An incomplete power check or missing prerequisite invalidates this session.
if (( status == 2 )); then exit 2; fi
for count in 1000 100000; do
    run "sort-$count" "$tools/smoke-linux" --ready-desktop --files "$count" --sorting --navigation "$after"
done
# Keep the million-file fixture on the selected evidence volume. Many /tmp
# mounts have fewer than one million inodes available.
TMPDIR="$out" run million "$tools/compare-launch" "${power[@]}" --million "$after"
run stress "$tools/smoke-linux" --ready-desktop --files 1000 --stress "${ODYSSEY_SCREEN_LAUNCHES:-1000}" "$after"
exit "$status"
