"""One run's aggregate CPU budget, including nested build and game scopes."""
import os
from pathlib import Path
import re
import subprocess
import sys
import uuid


SLICE_ENV = "_ZELDA_RUN_CPU_SLICE"
SLICE_NAME = re.compile(r"zeldarun[0-9a-f]{32}\.slice\Z")


def current_slice():
    name = os.environ.get(SLICE_ENV)
    if not name or not SLICE_NAME.fullmatch(name):
        raise ValueError("missing or invalid run-owned CPU slice")
    if f"/{name}/" not in Path("/proc/self/cgroup").read_text():
        raise ValueError("CPU budget marker does not match this process's cgroup")
    return name


def control(*arguments):
    result = subprocess.run(["systemctl", "--user", *arguments],
                            capture_output=True, text=True, timeout=20)
    if result.returncode:
        raise RuntimeError(f"CPU budget control failed: {result.stderr.strip()}")
    return result.stdout.strip()


def settings(percent):
    cpus = len(os.sched_getaffinity(0))
    return dict(percent=percent, available_cpus=cpus,
                cpu_equivalents=cpus * percent / 100, slice=current_slice(),
                scope="aggregate build, preparation, transport and game")


def enter(percent):
    """Re-exec once inside an owned slice; return its status only in the caller."""
    if not 0 < percent <= 100:
        raise ValueError("CPU limit must be greater than zero and at most 100 percent")
    if SLICE_ENV not in os.environ:
        return run_scoped(percent)
    budget = settings(percent)
    name = budget["slice"]
    # The outer scope has already caused systemd to create this private slice.
    # Set its quota before any source hashing, build or server setup starts.
    control("set-property", "--runtime", name,
            f"CPUQuota={percent * budget['available_cpus']:g}%")
    group = control("show", name, "--property=ControlGroup", "--value")
    quota, period = (Path("/sys/fs/cgroup") / group.lstrip("/") / "cpu.max").read_text().split()
    if quota == "max" or abs(int(quota) / int(period) - budget["cpu_equivalents"]) > 1 / int(period):
        raise RuntimeError("run-owned CPU quota was not applied to the kernel cgroup")
    print(f"CPU budget: {percent:g}% of {budget['available_cpus']} available CPUs "
          f"({budget['cpu_equivalents']:g} CPU equivalents), shared across the entire run",
          flush=True)
    return None


def run_scoped(percent):
    name = "zeldarun" + uuid.uuid4().hex + ".slice"
    env = dict(os.environ, **{SLICE_ENV: name})
    command = ["systemd-run", "--user", "--scope", "--quiet", "--collect",
               "--slice=" + name, "--unit=" + name.removesuffix(".slice") + "launcher",
               "--", sys.executable, str(Path(__file__).with_name("run-game.py").resolve()), *sys.argv[1:]]
    status = 1
    try:
        result = subprocess.run(command, env=env)
        status = result.returncode if result.returncode >= 0 else 128 - result.returncode
    finally:
        # Only this invocation's random slice is touched. Its siblings and all
        # machine-wide resource settings remain unchanged.
        for arguments in (("stop", name), ("revert", name)):
            try:
                control(*arguments)
            except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                print(f"CPU budget cleanup: {error}", file=sys.stderr, flush=True)
                if status == 0:
                    status = 1
    return status
