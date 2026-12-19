"""Compare alternating Odyssey launches using the Linux desktop smoke test."""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
from statistics import median
import subprocess
import sys


SMOKE = Path(__file__).resolve().parents[1] / "target/release/examples/smoke-linux"
ARMS = ("baseline", "candidate")
ELAPSED = "launch_to_observed_count_ms"
FRAME = "launch_to_first_populated_frame_ms"
BACK = "navigation_to_observed_count_ms"
CPU = ("launch_cpu_ms", "settled_cpu_ms")
RSS = "resident_mib"
PEAK = "peak_resident_mib"


def power():
    paths = [
        *Path("/sys/class/power_supply").glob("BAT*/status"),
        Path("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
        Path("/sys/firmware/acpi/platform_profile"),
    ]
    return {str(path): path.read_text().strip() for path in paths if path.exists()}


def validate(row, files, digest, ready):
    expected = {
        "application": "Odyssey",
        "fixture_source": "generated",
        "visible_files": files,
        "observed_count_label": f"{files} items",
        "binary_sha256": digest,
        "ready_desktop": ready,
        "idle_cpu_ticks": 0,
        "ticks_per_second": os.sysconf("SC_CLK_TCK"),
    }
    for key, value in expected.items():
        actual = row.get(key)
        if type(actual) is not type(value) or actual != value:
            raise ValueError(f"expected {key}={value!r}, got {actual!r}")
    for key in (ELAPSED, FRAME, BACK, *CPU, RSS, PEAK, "idle_window_s"):
        value = row.get(key)
        if type(value) not in (int, float) or not math.isfinite(value) or value <= 0:
            raise ValueError(f"invalid {key}={value!r}")
    if row["settled_cpu_ms"] < row["launch_cpu_ms"]:
        raise ValueError("cumulative CPU time went backwards")
    if row[PEAK] < row[RSS] or row["idle_window_s"] < 3:
        raise ValueError("inconsistent peak RSS or incomplete idle interval")


def compare(files, samples, args):
    failed = False
    tick_ms = max(10, 1000 / os.sysconf("SC_CLK_TCK"))
    tolerances = {**dict.fromkeys((ELAPSED, FRAME, BACK), args.time_pct),
                  **dict.fromkeys(CPU, args.cpu_pct), RSS: args.rss_pct, PEAK: args.rss_pct}
    for key, pct in tolerances.items():
        before, after = (median(row[key] for row in samples[arm]) for arm in ARMS)
        limit = before + max(before * pct / 100, tick_ms if key in CPU else 0)
        failed |= after > limit
        print(f"{files} {key} median {before:.2f} -> {after:.2f} "
              f"(limit {limit:.2f})" + (" REGRESSION" if after > limit else ""))
    if args.max_load_ms is not None:
        slowest = max(row[ELAPSED] for row in samples["candidate"])
        missed = slowest >= args.max_load_ms
        print(f"{files} slowest candidate {slowest:.2f} ms (target < {args.max_load_ms} ms)"
              + (" MISSED" if missed else ""))
        failed |= missed
    if args.max_cpu_ms is not None:
        cpu = median(row["launch_cpu_ms"] for row in samples["candidate"])
        missed = cpu >= args.max_cpu_ms
        print(f"{files} candidate median CPU {cpu:.2f} ms (target < {args.max_cpu_ms} ms)"
              + (" MISSED" if missed else ""))
        failed |= missed
    return failed


def benchmark(args):
    binaries = {arm: getattr(args, arm).resolve() for arm in ARMS}
    hashes = {}
    for arm, path in binaries.items():
        with path.open("rb") as binary:
            hashes[arm] = hashlib.file_digest(binary, "sha256").hexdigest()
    profile = power()
    failed = False
    with args.output.open("x", buffering=1) as log:
        for files in (1000, 100000):
            command = [SMOKE, "--files", str(files), "--navigation"]
            if args.ready_desktop:
                command.append("--ready-desktop")
            samples = {arm: [] for arm in ARMS}
            for pair in range(1, args.pairs + 1):
                for arm in ARMS if pair % 2 else reversed(ARMS):
                    start = power()
                    row = json.loads(subprocess.check_output([*command, binaries[arm]]))
                    if not isinstance(row, dict):
                        raise ValueError("expected a smoke-linux JSON object")
                    row.update(arm=arm, pair=pair, start=start, end=power())
                    print(json.dumps(row, allow_nan=False), file=log)
                    if start != profile or row["end"] != profile:
                        raise ValueError("power profile changed during comparison")
                    validate(row, files, hashes[arm], args.ready_desktop)
                    samples[arm].append(row)
            failed |= compare(files, samples, args)
    return int(failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--output", type=Path, required=True, help="new JSONL file")
    parser.add_argument("--ready-desktop", action="store_true",
                        help="wait for the private desktop before timing each launch")
    parser.add_argument("--pairs", type=int, default=10, help="per folder size (default 10)")
    parser.add_argument("--max-load-ms", type=int, help="require every candidate launch below this time")
    parser.add_argument("--max-cpu-ms", type=int,
                        help="require candidate median CPU through the full count below this time per size")
    parser.add_argument("--time-pct", type=float, default=10, help="elapsed tolerance (default 10%%)")
    parser.add_argument("--cpu-pct", type=float, default=10, help="CPU tolerance (default 10%%, at least 10 ms)")
    parser.add_argument("--rss-pct", type=float, default=2, help="RSS tolerance (default 2%%)")
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("pairs must be positive")
    if args.max_load_ms is not None and args.max_load_ms < 1:
        parser.error("max-load-ms must be positive")
    if args.max_cpu_ms is not None and args.max_cpu_ms < 1:
        parser.error("max-cpu-ms must be positive")
    for pct in (args.time_pct, args.cpu_pct, args.rss_pct):
        if not math.isfinite(pct) or pct < 0:
            parser.error("tolerances must be finite nonnegative percentages")
    try:
        return benchmark(args)
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        print(f"comparison incomplete: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
