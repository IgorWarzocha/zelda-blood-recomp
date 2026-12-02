"""Runner report scopes; standalone diagnostic commands are not collectors."""
from importlib import import_module


def scopes():
    return ("frame_causal",)


def collect(scope, out, phase):
    if scope not in scopes():
        raise ValueError(f"Unknown diagnostic scope: {scope}")
    return import_module(f"diagnostics.{scope}").collect(out, phase)
