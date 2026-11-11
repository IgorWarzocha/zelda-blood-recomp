"""Shader compiler owner: translation, preparation and executed shader faults."""
from ._shared import logs


def collect(out, phase):
    return logs(out, phase,
                ("ampere-spirv/", "shader/", "original Ampere", "compiler", "native Ampere access", "preparation", "spirv"),
                ("pipeline preparation finished", "preparation joined", "compiler worker"))
