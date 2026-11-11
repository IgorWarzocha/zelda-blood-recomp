"""NVN owner: residency, reclamation, resource ownership and native access."""
from ._shared import logs, memory


def collect(out, phase):
    return (memory(out) if phase != "build" else []) + logs(out, phase,
                ("nvn/", "native image", "canonical", "heap", "resident", "budget", "native Ampere access", "coherent resource"),
                ("host idle-heap release", "texture residency budget", "texture lru", "canonical"))
