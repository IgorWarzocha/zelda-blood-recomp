"""Opt-in audio owner: delivery, decoding and actual movie cadence."""
from ._shared import logs


def collect(out, phase):
    return logs(out, phase, ("audio/", "codec/", "audio:", "codec.", "underrun", "movie cadence"), ("audio:", "codec.av1", "movie cadence"))
