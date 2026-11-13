#!/usr/bin/env python3
"""Compare actual source analysis and warm receipts once, within 55 seconds."""
import argparse
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source_root", type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/native-eligibility"))
    args = parser.parse_args()
    try:
        return subprocess.run(
            [str(args.binary.resolve()), str(args.source_root.resolve())],
            timeout=55,
            check=False,
        ).returncode
    except subprocess.TimeoutExpired:
        parser.exit(1, "native eligibility comparison exceeded 55-second total budget; no automatic rerun\n")


if __name__ == "__main__":
    raise SystemExit(main())
