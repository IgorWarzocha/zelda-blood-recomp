#!/usr/bin/env python3
"""Compare real captured shader requests through the owning serial/pool paths."""

import argparse
import json
import os
from pathlib import Path
import re
import resource
import subprocess
import time


def tree_usage(pid):
    """Include children spawned by any compiler worker thread, not just main."""
    pending, visited, rss = [pid], set(), 0
    while pending:
        current = pending.pop()
        if current in visited:
            continue
        visited.add(current)
        try:
            base = Path(f"/proc/{current}")
            rss += int((base / "statm").read_text().split()[1]) * os.sysconf("SC_PAGE_SIZE")
            for task in (base / "task").iterdir():
                try:
                    pending.extend(map(int, (task / "children").read_text().split()))
                except OSError:
                    pass
        except (OSError, IndexError, ValueError):
            pass
    return rss, len(visited)


def measure(command, stem):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.monotonic()
    peak_rss = peak_processes = 0
    with stem.with_suffix(".out").open("w") as out, stem.with_suffix(".err").open("w") as err:
        process = subprocess.Popen(command, stdout=out, stderr=err)
        while process.poll() is None:
            rss, processes = tree_usage(process.pid)
            peak_rss, peak_processes = max(peak_rss, rss), max(peak_processes, processes)
            time.sleep(0.05)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = {
        "command": list(map(str, command)), "exit": process.returncode,
        "wall_s": time.monotonic() - started,
        "user_s": after.ru_utime - before.ru_utime,
        "system_s": after.ru_stime - before.ru_stime,
        "peak_tree_rss_bytes_sampled": peak_rss,
        "peak_processes_sampled": peak_processes, "sample_s": 0.05,
    }
    stem.with_suffix(".resources.json").write_text(json.dumps(result, indent=2) + "\n")
    if process.returncode:
        raise RuntimeError(f"{stem.name} failed; see {stem}.err")
    output = stem.with_suffix(".out").read_text()
    print(output, end="", flush=True)
    print(json.dumps(result), flush=True)
    return tuple(re.search(rf"{field}=([0-9a-f]+)", output)[1]
                 for field in ("capture_digest", "compiler_identity", "output_digest"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture_root", type=Path, help="private shader-cache containing variants/*.variant")
    parser.add_argument("new_results", type=Path, help="new private ignored directory; never cleared or reused")
    parser.add_argument("translator", type=Path, help="current totk_xlate with adjacent .id")
    parser.add_argument("--host", required=True, nargs=7, metavar=("PHYSICAL_STORAGE", "FLOAT64", "ALIGN", "SUBGROUP", "GATHER", "GEOMETRY", "MATRIX_SHARED"), help="actual device facts; booleans 0|1; geometry 0 means unset")
    parser.add_argument("--budget", choices=("startup", "runtime", "both"), default="both")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    args.capture_root = args.capture_root.resolve()
    args.translator = args.translator.resolve()
    args.new_results = args.new_results.resolve()
    args.new_results.mkdir(parents=True, exist_ok=False)
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "-p", "shader", "--bin", "captured-preparation"], cwd=root, check=True)
    budgets = ["startup", "runtime"] if args.budget == "both" else [args.budget]
    cases = [("serial", budgets[0])] + [("parallel", budget) for budget in budgets]
    expected = None
    for mode, budget in cases:
        name = f"{mode}-{budget}"
        command = [root / "target/release/captured-preparation", mode, budget,
                   args.capture_root, args.new_results / f"{name}-cache", args.translator, *args.host]
        identity = measure(command, args.new_results / name)
        if expected is not None and identity != expected:
            raise RuntimeError("capture/compiler/full-output identities differ between runs")
        expected = identity
    print("serial/parallel capture+compiler+full-output identity PASS")


if __name__ == "__main__":
    main()
