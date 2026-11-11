#!/usr/bin/env python3
"""Compare real captured shader requests through the owning serial/pool paths."""

import argparse
import json
import os
from pathlib import Path
import re
import resource
import signal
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
    return rss, visited


def terminate_owned(process):
    # Stop the unreaped owner before collecting groups: its compiler child
    # group leaders cannot be reaped/PID-reused while we kill their groups.
    if process.poll() is not None:
        return
    try:
        os.kill(process.pid, signal.SIGSTOP)
        _, status = os.waitpid(process.pid, os.WUNTRACED)
        if not os.WIFSTOPPED(status):
            process.returncode = os.waitstatus_to_exitcode(status)
            return
        _, pids = tree_usage(process.pid)
        groups = set()
        for pid in pids:
            try:
                group = os.getpgid(pid)
                if group in pids:
                    groups.add(group)
            except ProcessLookupError:
                pass
        for group in groups - {process.pid}:
            try:
                os.killpg(group, signal.SIGKILL)
            except ProcessLookupError:
                pass
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


def measure(command, stem, deadline):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.monotonic()
    peak_rss = peak_processes = 0
    timed_out = False
    with stem.with_suffix(".out").open("w") as out, stem.with_suffix(".err").open("w") as err:
        process = subprocess.Popen(command, stdout=out, stderr=err, start_new_session=True)
        try:
            while process.poll() is None:
                rss, pids = tree_usage(process.pid)
                peak_rss, peak_processes = max(peak_rss, rss), max(peak_processes, len(pids))
                if time.monotonic() >= deadline:
                    timed_out = True
                    terminate_owned(process)
                    break
                time.sleep(0.05)
        except BaseException:
            terminate_owned(process)
            raise
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = {
        "command": list(map(str, command)), "exit": process.returncode, "timed_out": timed_out,
        "wall_s": time.monotonic() - started,
        "user_s": after.ru_utime - before.ru_utime,
        "system_s": after.ru_stime - before.ru_stime,
        "peak_tree_rss_bytes_sampled": peak_rss,
        "peak_processes_sampled": peak_processes, "sample_s": 0.05,
    }
    stem.with_suffix(".resources.json").write_text(json.dumps(result, indent=2) + "\n")
    if timed_out:
        raise RuntimeError(f"total comparison budget exhausted during {stem.name}; partial results retained, no comparison claimed")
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
    parser.add_argument("--budget", choices=("startup", "runtime"), default="startup", help="one worker-budget comparison, never a repeat matrix")
    parser.add_argument("--cache-state", choices=("cold", "disk", "memory"), default="cold", help="one cache-state comparison; warm choices require cold setup within the same total budget")
    parser.add_argument("--limit", type=int, default=16, help="first N sorted real captures, explicitly labelled subset; 0 selects all")
    parser.add_argument("--seconds", type=float, default=60, help="TOTAL wall-time budget for the pair; ask before extending beyond 60")
    args = parser.parse_args()
    if args.limit < 0 or not 0 < args.seconds < float("inf"):
        parser.error("limit must be nonnegative and seconds must be finite and positive")
    root = Path(__file__).resolve().parents[2]
    args.capture_root = args.capture_root.resolve()
    args.translator = args.translator.resolve()
    args.new_results = args.new_results.resolve()
    args.new_results.mkdir(parents=True, exist_ok=False)
    deadline = time.monotonic() + args.seconds
    build = subprocess.Popen(["cargo", "build", "--release", "--offline", "--locked", "-p", "shader", "--bin", "captured-preparation"], cwd=root, start_new_session=True)
    try:
        build.wait(timeout=max(0.001, deadline - time.monotonic()))
    except BaseException:
        terminate_owned(build)
        raise
    if build.returncode:
        raise RuntimeError("scoped build failed; no comparison launched")
    expected = None
    for mode in ("serial", "parallel"):
        if time.monotonic() >= deadline:
            raise RuntimeError("total comparison budget exhausted; no further case launched")
        name = f"{mode}-{args.budget}"
        command = [root / "target/release/captured-preparation", mode, args.budget,
                   args.capture_root, args.new_results / f"{name}-cache", args.translator, *args.host, str(args.limit), args.cache_state]
        identity = measure(command, args.new_results / name, deadline)
        if expected is not None and identity != expected:
            raise RuntimeError("capture/compiler/full-output identities differ between runs")
        expected = identity
    print("serial/parallel capture+compiler+full-output identity PASS")


if __name__ == "__main__":
    main()
