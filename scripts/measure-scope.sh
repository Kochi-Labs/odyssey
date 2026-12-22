#!/usr/bin/env bash
# Linux-only test aid. Charge a fixture and its descendants, including
# reparented children, to a fresh cgroup. Output one aggregate line on stderr.
set -euo pipefail
if (( $# == 0 )); then
    echo "usage: $0 COMMAND [ARG ...]" >&2
    exit 2
fi
if [[ $1 != --collector ]]; then
    unit=odyssey-bench-$$-$RANDOM.scope
    exec systemd-run --user --scope --quiet --unit="$unit" -- \
        bash "$0" --collector "$unit" "$@"
fi
shift
unit=$1
shift
IFS=: read -r hierarchy controllers path < /proc/self/cgroup
if [[ $hierarchy != 0 || -n $controllers || ${path##*/} != "$unit" ||
      ! $unit =~ ^odyssey-bench-[0-9]+-[0-9]+\.scope$ ]]; then
    echo "Expected an isolated cgroup v2 scope" >&2
    exit 2
fi
group=/sys/fs/cgroup$path
for file in cpu.stat memory.peak memory.stat cgroup.procs; do
    test -r "$group/$file" || exit 2
done
read -r name start _ < "$group/cpu.stat"
[[ $name == usage_usec ]]

samples=0 missed=0 pss=0 file_peak=0
sample() {
    local pid field amount rest total=0
    left=0
    while read -r pid; do
        [[ $pid != "$$" ]] || continue
        left=$((left+1))
        # A short-lived child can vanish between enumeration and open.
        # Keep the kernel counters and flag incomplete PSS coverage.
        amount=
        {
            while read -r field amount rest; do
                if [[ $field == Pss: ]]; then
                    total=$((total+amount))
                    break
                fi
            done < "/proc/$pid/smaps_rollup"
        } 2>/dev/null || true
        if [[ ${field:-} != Pss: || -z $amount ]]; then
            missed=$((missed+1))
        fi
    done < "$group/cgroup.procs"
    if ((total > pss)); then pss=$total; fi
    while read -r field amount; do
        if [[ $field == file ]]; then
            if ((amount > file_peak)); then file_peak=$amount; fi
            break
        fi
    done < "$group/memory.stat"
    samples=$((samples+1))
}

"$@" &
child=$!
while kill -0 "$child" 2>/dev/null; do
    sample
    sleep 0.1
done
status=0
wait "$child" || status=$?
for ((i=0; i<=50; i++)); do
    sample
    if (( left == 0 || i == 50 )); then break; fi
    sleep 0.1
done
read -r name end _ < "$group/cpu.stat"
[[ $name == usage_usec ]]
read -r peak < "$group/memory.peak"
printf 'ODYSSEY_SCOPE {"cpu_us":%d,"memory_peak_bytes":%d,"sampled_file_bytes":%d,"sampled_pss_kib":%d,"samples":%d,"missed_reads":%d,"remaining":%d,"exit":%d}\n' \
    "$((end-start))" "$peak" "$file_peak" "$pss" "$samples" "$missed" "$left" "$status" >&2
if ((left > 0)); then exit 1; fi
exit "$status"
