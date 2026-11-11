"""CPU/recompiler owner: guest execution and native code generation."""
from ._shared import logs


def collect(out, phase):
    return logs(out, phase, ("cpu/", "compiled-guest/", "recomp", "guest exception", "panic", "signal"))
