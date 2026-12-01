"""Shared CPU ceiling for concurrent native-build and shader-preparation runs."""
import os
from pathlib import Path
import re
import subprocess


COMMON = "zelda_cpu.slice"
PERIOD_USEC = 10_000
PERIOD_PROPERTY = "CPUQuotaPeriodSec=10ms"


def child_slice(kind, token):
    if kind not in ("run", "shader", "native") or not re.fullmatch(r"[0-9a-f]{32}", token):
        raise ValueError("invalid owned CPU-envelope identity")
    return f"zelda_cpu-{kind}{token}.slice"


def verify_uncapped(directory):
    try:
        quota = (directory / "cpu.max").read_text().split()[0]
    except FileNotFoundError:
        # An active child has no local CPU quota when its parent hasn't
        # enabled the CPU controller for children (common after a reboot).
        if directory.is_dir() and "cpu" not in (directory.parent / "cgroup.subtree_control").read_text().split():
            return
        raise
    if quota != "max":
        raise RuntimeError(f"{directory} still has CPU quota {quota}")


def configure_parent(percent=75):
    # Call from an owned child scope: systemd must have instantiated its parent.
    # The stable parent is shared; callers clean up only their UUID children.
    uncapped = percent is None or percent >= 100
    if uncapped:
        subprocess.run(["systemctl", "--user", "set-property", "--runtime", COMMON,
                        "CPUQuota="], check=True, stdout=subprocess.DEVNULL)
    else:
        quota = len(os.sched_getaffinity(0)) * percent
        subprocess.run(["systemctl", "--user", "set-property", "--runtime", COMMON,
                        f"CPUQuota={quota}%", PERIOD_PROPERTY], check=True, stdout=subprocess.DEVNULL)
    group = subprocess.check_output(["systemctl", "--user", "show", "--value", "-p", "ControlGroup", COMMON], text=True).strip()
    if not group.startswith("/") or ".." in group.split("/"):
        raise RuntimeError("shared CPU envelope has no active cgroup")
    directory = Path("/sys/fs/cgroup") / group.lstrip("/")
    if uncapped:
        verify_uncapped(directory)
    else:
        limit, period = (directory / "cpu.max").read_text().split()
        if limit == "max" or int(period) != PERIOD_USEC or int(limit) * 100 > quota * int(period):
            raise RuntimeError("shared aggregate CPU ceiling was not applied")
    return COMMON
