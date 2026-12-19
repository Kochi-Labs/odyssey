"""Exercise the launch comparison without starting a desktop."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("compare-launch.py")
main = runpy.run_path(str(SCRIPT))["main"]


class LaunchComparison(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.output = Path(directory.name) / "samples.jsonl"
        self.binaries = [self.output.with_name(name) for name in ("before", "after")]
        for binary in self.binaries:
            binary.write_text(binary.name)
        self.candidate = {}

    def smoke(self, command):
        self.assertEqual(command[1], "--files")
        self.assertEqual(command[3], "--navigation")
        files = int(command[2])
        binary = command[-1]
        row = dict(application="Odyssey", fixture_source="generated",
                   binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                   ready_desktop="--ready-desktop" in command, visible_files=files,
                   observed_count_label=f"{files} items", idle_cpu_ticks=0,
                   ticks_per_second=os.sysconf("SC_CLK_TCK"),
                   launch_to_observed_count_ms=200, navigation_to_observed_count_ms=300,
                   launch_to_first_populated_frame_ms=120, idle_window_s=3.0,
                   launch_cpu_ms=100, settled_cpu_ms=110, resident_mib=60, peak_resident_mib=61)
        if binary == self.binaries[1]:
            row.update(self.candidate)
        return json.dumps(row)

    def check(self, *options, power=None):
        argv = [str(SCRIPT), *map(str, self.binaries), "--output", str(self.output), *options]
        self.messages = StringIO()
        with (
            patch.object(sys, "argv", argv),
            patch.object(subprocess, "check_output", side_effect=self.smoke),
            patch.dict(main.__globals__, power=power or (lambda: {})),
            redirect_stdout(self.messages), redirect_stderr(self.messages),
        ):
            return main()

    def test_alternates_ten_pairs_per_size(self):
        self.assertEqual(self.check("--ready-desktop"), 0)
        rows = [json.loads(line) for line in self.output.read_text().splitlines()]
        self.assertEqual([r["visible_files"] for r in rows], [1000] * 20 + [100000] * 20)
        self.assertEqual([r["arm"] for r in rows],
                         ["baseline", "candidate", "candidate", "baseline"] * 10)
        self.assertEqual([r["pair"] for r in rows], [n // 2 + 1 for n in range(20)] * 2)
        self.assertTrue(all(r["ready_desktop"] for r in rows))

    def test_cpu_tick_floor_and_regressions(self):
        self.candidate = dict(launch_cpu_ms=110, settled_cpu_ms=120)
        self.assertEqual(self.check("--pairs", "1", "--cpu-pct", "0"), 0)
        self.output.unlink()
        self.candidate = dict(launch_to_observed_count_ms=221, launch_cpu_ms=120,
                              settled_cpu_ms=130, resident_mib=62, peak_resident_mib=63,
                              launch_to_first_populated_frame_ms=135, navigation_to_observed_count_ms=350)
        self.assertEqual(self.check("--pairs", "1"), 1)
        self.assertEqual(self.messages.getvalue().count("REGRESSION"), 14)

    def test_absolute_limit_applies_only_to_candidate_and_is_strict(self):
        self.candidate = dict(launch_to_observed_count_ms=199)
        self.assertEqual(self.check("--pairs", "1", "--max-load-ms", "200"), 0)
        self.output.unlink()
        self.assertEqual(self.check("--pairs", "1", "--max-load-ms", "199"), 1)
        self.assertEqual(self.messages.getvalue().count("MISSED"), 2)

    def test_cpu_budget_is_strict_and_per_size_even_when_relative_checks_pass(self):
        original = self.smoke
        small = iter([80, 80, 100])
        large = iter([80, 90, 90])

        def sample(command):
            if command[-1] == self.binaries[1]:
                values = small if command[2] == "1000" else large
                self.candidate["launch_cpu_ms"] = next(values)
            return original(command)

        self.smoke = sample
        self.assertEqual(self.check("--pairs", "3", "--max-cpu-ms", "90"), 1)
        output = self.messages.getvalue()
        self.assertNotIn("REGRESSION", output)
        self.assertEqual(output.count("MISSED"), 1)
        self.assertIn("100000 candidate median CPU 90.00 ms (target < 90 ms) MISSED", output)

    def test_median_ignores_isolated_outlier(self):
        original = self.smoke
        times = iter([2000, 210, 210] * 2)

        def outlier(command):
            if command[-1] == self.binaries[1]:
                self.candidate["launch_to_observed_count_ms"] = next(times)
            return original(command)

        self.smoke = outlier
        self.assertEqual(self.check("--pairs", "3", "--time-pct", "5"), 0)
        self.assertEqual(self.messages.getvalue().count("200.00 -> 210.00"), 2)

    def test_invalid_observations(self):
        for key, value in (
            ("visible_files", 999), ("observed_count_label", "999 items"),
            ("binary_sha256", "wrong"), ("ready_desktop", True),
            ("idle_cpu_ticks", 1), ("resident_mib", None), ("launch_cpu_ms", False),
        ):
            with self.subTest(key=key):
                self.output.unlink(missing_ok=True)
                self.candidate = {key: value}
                self.assertEqual(self.check("--pairs", "1"), 2)
                self.assertIn(key, self.messages.getvalue())

    def test_power_transition_rejected(self):
        profiles = iter([{"status": "Discharging"}] * 3 + [{"status": "Charging"}] * 2)
        self.assertEqual(self.check("--pairs", "1", power=lambda: next(profiles)), 2)
        self.assertIn("power profile changed", self.messages.getvalue())


if __name__ == "__main__":
    unittest.main()
