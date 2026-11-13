#!/usr/bin/env python3
"""One <=30s captured-source inspection; run once per side of a comparison.

Measures the existing CLI (source analysis, formatting and offset evaluation),
not isolated runtime admission or gameplay. No build, warmup or repeat loop.
"""
import argparse
import json
import resource
import subprocess
import tempfile
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("code", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--dispatch", type=int, nargs=3, required=True)
    args = parser.parse_args()
    if any(value <= 0 for value in args.dispatch):
        parser.error("dispatch must be actual positive captured geometry")
    command = [str(args.compiler.resolve()), "inspect", str(args.control),
               str(args.code), "--dispatch", *map(str, args.dispatch)]
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.monotonic()
    with tempfile.TemporaryFile(mode="w+t") as output:
        result = subprocess.run(command, stdout=output, timeout=30, check=False)
        elapsed = time.monotonic() - started
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        output.seek(0)
        bounds = [line.rstrip() for line in output
                  if line.startswith(("consumer=", "dispatch-offset-bounds"))]
    if result.returncode:
        raise SystemExit(result.returncode)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps({
        "command": command, "elapsed_s": elapsed,
        "child_user_s": after.ru_utime - before.ru_utime,
        "child_system_s": after.ru_stime - before.ru_stime,
        "consumer_count": sum(line.startswith("consumer=") for line in bounds),
        "bounds": bounds,
        "meaning": "captured-source CLI cost; not game/admission acceptance",
    }, indent=2) + "\n")
    print(f"{elapsed:.6f}s; {len(bounds) - 1} consumers; {args.output}")


if __name__ == "__main__":
    main()
