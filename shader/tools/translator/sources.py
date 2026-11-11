"""Validate vendored inputs, then patch only a disposable build copy."""

import hashlib
import json
import os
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
    if len(patches) != 43 or not (xlate / "patches" / OPTIONAL_MINMAX).is_file():
        raise RuntimeError("expected the 43 pinned translator patches")
    return [path for path in patches if defined_minmax or path.name != OPTIONAL_MINMAX]


def prepare(vendor: Path, xlate: Path, build: Path, defined_minmax: bool) -> Path:
    verify_vendor(vendor)
    source = build / "ryujinx"
    if source.exists():
        shutil.rmtree(source)
    shutil.copytree(vendor / "ryujinx", source)
    # This disposable tree is not a Git working tree. Discovering the enclosing
    # project makes git-style patches filter paths against build/'s prefix and
    # silently skip them, while traditional patches happen to apply.
    env = dict(os.environ)
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_PREFIX"):
        env.pop(name, None)
    env["GIT_CEILING_DIRECTORIES"] = str(build.resolve().parent)
    env["LC_ALL"] = "C"
    for patch in selected_patches(xlate, defined_minmax):
        for check in (["--check"], []):
            result = subprocess.run(
                ["git", "apply", *check, "--verbose", "--whitespace=nowarn", "--directory", "ryujinx", str(patch.resolve())],
                cwd=build, env=env, capture_output=True, text=True,
            )
            if result.returncode != 0:
                raise RuntimeError(f"translator patch failed: {patch.name}: {result.stderr}")
            if "Skipped patch" in result.stderr:
                raise RuntimeError(f"translator patch was not applied: {patch.name}: {result.stderr}")
    return source
