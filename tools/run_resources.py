"""One run's aggregate CPU and memory budgets, including nested scopes."""
import os
from pathlib import Path
import re
import subprocess
import sys
import uuid

import run_memory
import cpu_envelope


SLICE_ENV = "_ZELDA_RUN_CPU_SLICE"
SLICE_NAME = re.compile(r"zelda_cpu-run[0-9a-f]{32}\.slice\Z")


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
    percent = 100 if percent is None else percent
    cpus = len(os.sched_getaffinity(0))
    info = {line.split(':', 1)[0]: int(line.split()[1]) * 1024
            for line in Path('/proc/meminfo').read_text().splitlines()
            if line.startswith(('MemTotal:', 'SwapTotal:'))}
    page = os.sysconf('SC_PAGE_SIZE')
    maximum = (info['MemTotal'] * 3 // 4) // page * page
    swaps = [Path(line.split()[0]).resolve().name
             for line in Path('/proc/swaps').read_text().splitlines()[1:]]
    # Zram occupies physical RAM; a cgroup cannot select a different swap device.
    ram_swap = any((Path('/sys/block') / name / 'comp_algorithm').exists() for name in swaps)
    return dict(percent=percent, available_cpus=cpus,
                cpu_equivalents=cpus * percent / 100, slice=current_slice(),
                memory_max_bytes=maximum, memory_high_bytes=(maximum * 9 // 10) // page * page,
                memory_swap_max_bytes=0 if ram_swap else min(info['SwapTotal'], 2 * 1024**3),
                ram_backed_swap=ram_swap,
                scope="aggregate build, preparation, transport and game")


def enter(percent, entrypoint=None):
    """Re-exec once inside an owned slice; return its status only in the caller."""
    percent = 100 if percent is None else percent
    if not 1 <= percent <= 100:
        raise ValueError("CPU limit must be between 1 and 100 percent")
    if SLICE_ENV not in os.environ:
        return run_scoped(percent, entrypoint)
    budget = settings(percent)
    uncapped = percent >= 100
    cpu_envelope.configure_parent(percent)
    name = budget["slice"]
    # The outer scope has already caused systemd to create this private slice.
    # Set its quota before any source hashing, build or server setup starts.
    cpu_props = ("CPUQuota=",) if uncapped else (
        f"CPUQuota={percent * budget['available_cpus']:g}%",
        cpu_envelope.PERIOD_PROPERTY,
    )
    control("set-property", "--runtime", name,
            *cpu_props,
            f"MemoryHigh={budget['memory_high_bytes']}",
            f"MemoryMax={budget['memory_max_bytes']}",
            f"MemorySwapMax={budget['memory_swap_max_bytes']}")
    group = control("show", name, "--property=ControlGroup", "--value")
    directory = Path("/sys/fs/cgroup") / group.lstrip("/")
    quota, period = (directory / "cpu.max").read_text().split()
    if uncapped:
        if quota != "max":
            raise RuntimeError(f"run-owned CPU quota could not be uncapped: {quota} {period}")
    else:
        # systemd lengthens tiny quotas to keep the kernel's minimum 1ms budget.
        period_clamped = percent * budget["available_cpus"] * cpu_envelope.PERIOD_USEC < 100_000
        if (quota == "max" or (not period_clamped and int(period) != cpu_envelope.PERIOD_USEC)
                or abs(int(quota) / int(period) - budget["cpu_equivalents"]) > 1 / int(period)):
            raise RuntimeError("run-owned CPU quota was not applied to the kernel cgroup")
    for filename, key in (("memory.high", "memory_high_bytes"),
                          ("memory.max", "memory_max_bytes"),
                          ("memory.swap.max", "memory_swap_max_bytes")):
        actual = (directory / filename).read_text().strip()
        expected = budget[key]
        if actual == 'max' or int(actual) != expected:
            raise RuntimeError(f"run-owned {filename} was not applied: {actual}")
    if uncapped:
        print(f"CPU budget: uncapped (100% of {budget['available_cpus']} available CPUs)", flush=True)
    else:
        print(f"CPU budget: {percent:g}% of {budget['available_cpus']} available CPUs "
              f"({budget['cpu_equivalents']:g} CPU equivalents), 10ms quota period, shared across the entire run",
              flush=True)
    print(f"Memory budget: high={budget['memory_high_bytes']} "
          f"max={budget['memory_max_bytes']} swap_max={budget['memory_swap_max_bytes']} bytes; "
          "run-local containment, not a compilation success guarantee", flush=True)
    return None


def run_scoped(percent, entrypoint=None):
    name = cpu_envelope.child_slice("run", uuid.uuid4().hex)
    evidence = run_memory.Evidence(name)
    env = dict(os.environ, **{SLICE_ENV: name})
    env.pop(run_memory.HANDOFF_ENV, None)
    env.update(evidence.environment())
    command = ["systemd-run", "--user", "--scope", "--quiet", "--collect",
               "--slice=" + name, "--unit=" + name.removesuffix(".slice") + "launcher",
               "--", sys.executable, str(Path(entrypoint or Path(__file__).with_name("run-game.py")).resolve()), *sys.argv[1:]]
    status = 1
    process = None
    try:
        process = subprocess.Popen(command, env=env)
        while process.poll() is None:
            evidence.sample()
            try:
                process.wait(timeout=run_memory.INTERVAL)
            except subprocess.TimeoutExpired:
                pass
        status = process.returncode if process.returncode >= 0 else 128 - process.returncode
    finally:
        evidence.finish(process.poll() if process is not None else None)
        # Only this invocation's random slice is touched. Its siblings and all
        # machine-wide resource settings remain unchanged.
        for arguments in (("stop", name), ("revert", name)):
            try:
                control(*arguments)
            except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                print(f"CPU budget cleanup: {error}", file=sys.stderr, flush=True)
                if status == 0:
                    status = 1
        if process is not None and process.poll() is None:
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                print("CPU budget cleanup: launcher did not exit after slice stop",
                      file=sys.stderr, flush=True)
    return status


def register_evidence(out):
    run_memory.register(out, os.environ.get(SLICE_ENV))
