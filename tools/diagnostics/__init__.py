"""Each public module owns collect(run_directory, phase) -> iterable[str]."""
from importlib import import_module
from pathlib import Path


def scopes():
    return tuple(sorted(p.stem for p in Path(__file__).parent.glob("*.py") if not p.name.startswith("_")))


def collect(scope, out, phase):
    if scope not in scopes():
        raise ValueError(f"Unknown diagnostic scope: {scope}")
    return import_module(f"diagnostics.{scope}").collect(out, phase)
