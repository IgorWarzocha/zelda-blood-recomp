#!/usr/bin/env python3
"""Report which captured Ampere programs translate.

Runs the ampere-spirv binary over a directory of TKNOR001 captures. Prints
one line per program, then the totals. Exits 1 when any program fails.
The capture bytes stay where they are. This script does not decode them.
"""

import os
import subprocess
import sys
from pathlib import Path


def binary() -> Path:
    env = os.environ.get("AMPERE_SPIRV")
    if env:
        return Path(env)
    root = Path(__file__).resolve().parents[2]
    return root / "target" / "release" / "ampere-spirv"


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: coverage.py <originals-dir>", file=sys.stderr)
        return 2
    originals = Path(sys.argv[1])
    tool = binary()
    if not tool.is_file():
        print(f"coverage: build {tool} first", file=sys.stderr)
        return 2
    result = subprocess.run([str(tool), "scan", str(originals), "--list"])
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
