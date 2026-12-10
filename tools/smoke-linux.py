#!/usr/bin/python3
"""Verify the GUI and measure one fresh Odyssey process on an isolated Linux desktop."""

import argparse
from collections import deque
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


@contextmanager
def running(command):
    with subprocess.Popen(command, stdout=subprocess.DEVNULL) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()


def wait_for(probe, description, process):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{process.args[0]} exited with status {process.returncode}")
        result = probe()
        if result:
            return result
        time.sleep(0.025)
    raise RuntimeError(f"Timed out waiting for {description}")


def find_control(desktop, role, name):
    from gi.repository import Atspi, GLib

    while GLib.MainContext.default().iteration(False):
        pass
    nodes = deque([desktop])
    while nodes:
        node = nodes.popleft()
        node_role = node.get_role()
        if node_role == role and node.get_name() == name:
            return node
        # The chrome and status are outside the virtualized list.
        if node_role != Atspi.Role.LIST:
            nodes.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
    return None


def cpu_ticks(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])  # utime and stime


def measure(args, desktop, folder):
    from gi.repository import Atspi

    started = time.monotonic()
    with running([args.binary, folder]) as app:
        def control(role, name):
            return wait_for(lambda: find_control(desktop, role, name), name, app)

        control(Atspi.Role.LABEL, f"{args.files} items")
        elapsed = time.monotonic() - started
        time.sleep(1)  # Let initial rendering and incremental sorting settle.
        before = cpu_ticks(app.pid)
        idle_start = time.monotonic()
        time.sleep(3)
        idle_window = time.monotonic() - idle_start
        idle_ticks = cpu_ticks(app.pid) - before
        status = Path(f"/proc/{app.pid}/status").read_text().splitlines()
        rss_kib = int(next(line for line in status if line.startswith("VmRSS:")).split()[1])

        toggle = control(Atspi.Role.TOGGLE_BUTTON, "Show hidden")
        if not toggle.do_action(0):
            raise RuntimeError("Could not activate Show hidden")
        control(Atspi.Role.LABEL, f"{args.files + 1} items")
        if not control(Atspi.Role.PUSH_BUTTON, "Up").do_action(0):
            raise RuntimeError("Could not activate Up")
        control(Atspi.Role.LABEL, str(folder.parent))
        control(Atspi.Role.LABEL, "1 item")

    with args.binary.open("rb") as executable:
        binary_hash = hashlib.file_digest(executable, "sha256").hexdigest()
    return {
        "binary_sha256": binary_hash,
        "visible_files": args.files,
        "launch_to_observed_count_ms": round(elapsed * 1000, 1),
        "resident_mib": round(rss_kib / 1024, 2),
        "idle_cpu_ticks": idle_ticks,
        "ticks_per_second": os.sysconf("SC_CLK_TCK"),
        "idle_window_s": round(idle_window, 3),
        "idle_cpu_percent_one_core": round(100 * idle_ticks / os.sysconf("SC_CLK_TCK") / idle_window, 2),
    }


def session(args):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    os.environ["AT_SPI_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    candidates = [shutil.which("at-spi2-registryd"), "/usr/libexec/at-spi2-registryd",
                  "/usr/lib/at-spi2-core/at-spi2-registryd"]
    registry = next((p for p in candidates if p and os.access(p, os.X_OK)), None)
    if not registry:
        raise RuntimeError("at-spi2-registryd executable required")
    fixture = runtime / "fixture" / "listing"
    fixture.mkdir(parents=True)
    for i in range(args.files):
        (fixture / f"entry-{i:06d}").touch()
    (fixture / ".hidden").touch()

    display = os.environ["WAYLAND_DISPLAY"]
    with running(["kwin_wayland", "--virtual", "--no-lockscreen", "--no-global-shortcuts",
                  "--no-kactivities", "--socket", display]) as compositor:
        wait_for((runtime / display).is_socket, "private Wayland socket", compositor)
        with running([registry]):
            subprocess.run(["gdbus", "wait", "--session", "--timeout=5", "org.a11y.atspi.Registry"], check=True)
            desktop = Atspi.get_desktop(0)
            print(json.dumps(measure(args, desktop, fixture), indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Odyssey binary from cargo build")
    parser.add_argument("--files", type=int, default=1000, help="visible empty files (default 1000)")
    parser.add_argument("--session", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    if args.files < 2:
        parser.error("--files must be at least 2")

    if args.session:
        session(args)
        return 0

    with tempfile.TemporaryDirectory(prefix="odyssey-smoke-") as tmp:
        env = dict(os.environ, XDG_RUNTIME_DIR=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp,
                   XDG_DATA_HOME=tmp, XDG_CURRENT_DESKTOP="OdysseyTest", GDK_BACKEND="wayland",
                   WAYLAND_DISPLAY="odyssey-headless", QT_QPA_PLATFORM="offscreen",
                   GTK_A11Y="atspi", GTK_THEME="Adwaita", GDK_DEBUG="no-portals",
                   GSK_RENDERER="cairo", GIO_USE_VFS="local", GSETTINGS_BACKEND="memory",
                   LC_ALL="C")
        return subprocess.run(["dbus-run-session", "--", sys.executable, __file__, "--session",
                               str(args.binary), "--files", str(args.files)], env=env).returncode


if __name__ == "__main__":
    sys.exit(main())
