#!/usr/bin/env bash
# Run in a login session with systemd user scopes and cgroup v2.
set -euo pipefail
cd "$(dirname "$0")/.."
results=$(mktemp -d)
trap 'rm -rf -- "$results"' EXIT
measure() {
    local name=$1 expected=$2 status=0
    shift 2
    scripts/measure-scope.sh "$@" 2>"$results/$name" || status=$?
    cat "$results/$name"
    test "$status" -eq "$expected"
}

measure unscoped 2 --collector odyssey-bench-0-0.scope true
grep -q 'Expected an isolated cgroup' "$results/unscoped"
measure early 17 bash -c 'exit 17'
grep -q '"remaining":0,"exit":17' "$results/early"
measure reparented 0 bash -c 'sleep 0.6 & exit 0'
grep -Eq '"sampled_pss_kib":[1-9][0-9]*,"samples":([2-9]|[0-9]{2,}),.*"remaining":0,"exit":0' "$results/reparented"
measure lingering 1 bash -c 'sleep 8 & exit 0'
grep -q '"remaining":1,"exit":0' "$results/lingering"
