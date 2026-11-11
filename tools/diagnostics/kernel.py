"""Kernel/loading owner: services, filesystem and guest execution failures."""
from ._shared import logs


def collect(out, phase):
    return logs(out, phase, ("kernel/", "fs/", "rt/", "service", "RomFS", "loading", "guest exception", "panic", "signal"))
