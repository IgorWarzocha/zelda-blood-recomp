"""Validate vendored inputs, then patch only a disposable build copy."""

import hashlib
import json
import shutil
import subprocess
from pathlib import Path

OPTIONAL_MINMAX = "0014-numeric-float-minmax-and-saturation.patch"


def source_hashes(base: Path) -> dict[str, str]:
    return {
        path.relative_to(base).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in sorted(base.rglob("*"))
        if path.is_file() and path != base / "sources.json"
    }


def verify_vendor(vendor: Path) -> None:
    expected = json.loads((vendor / "sources.json").read_text())["sha256"]
    actual = source_hashes(vendor)
    changed = sorted(name for name in expected.keys() | actual.keys()
                     if expected.get(name) != actual.get(name))
    if changed:
        raise RuntimeError(f"vendored shader source differs from sources.json: {changed[:8]}")


def selected_patches(xlate: Path, defined_minmax: bool) -> list[Path]:
    patches = sorted((xlate / "patches").glob("*.patch"))
    if len(patches) != 36 or not (xlate / "patches" / OPTIONAL_MINMAX).is_file():
        raise RuntimeError("expected the 36 pinned translator patches")
    return [path for path in patches if defined_minmax or path.name != OPTIONAL_MINMAX]


def prepare(vendor: Path, xlate: Path, build: Path, defined_minmax: bool) -> Path:
    verify_vendor(vendor)
    source = build / "ryujinx"
    if source.exists():
        shutil.rmtree(source)
    shutil.copytree(vendor / "ryujinx", source)
    for patch in selected_patches(xlate, defined_minmax):
        for check in (["--check"], []):
            subprocess.run(
                ["git", "apply", *check, "--whitespace=nowarn", "--directory", "ryujinx", str(patch)],
                cwd=build, check=True,
            )
    return source
