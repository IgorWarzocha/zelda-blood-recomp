#!/usr/bin/env python3
"""Capture one bounded official-perf profile in a real runner's movie phase.

Start this watcher before run-game, then write the runner's exact printed
``Run artifacts:`` directory into --run-file. Run it from the same tty as a
recent ``sudo -v``; no credential is read or stored by this script. Profiles
and symbolized output contain private game addresses and must stay private.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time


ROOT = Path(__file__).resolve().parents[1]


def run_path(marker):
    value = marker.read_text().strip()
    path = Path(value)
    if not path.is_absolute():
        raise ValueError("run marker must contain the exact absolute runner path")
    path = path.resolve(strict=True)
    if path.parent != (ROOT / "build/diagnostics").resolve() or not path.name.endswith("-performance"):
        raise ValueError("run marker is not an exact local performance run")
    return path


def target_pid(run, manifest):
    expected = Path(manifest["executable"]["path"]).resolve()
    native = str(Path(manifest["native_code"]["path"]).resolve())
    for path in sorted(run.glob("window-*.json")):
        try:
            window = json.loads(path.read_text())["window"]
            pid = int(window["pid"])
            proc = Path("/proc") / str(pid)
            if Path(os.readlink(proc / "exe")).resolve() != expected:
                continue
            command = (proc / "cmdline").read_bytes().split(b"\0")
            if os.fsencode(native) not in command:
                continue
            return pid
        except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError):
            continue
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-file", type=Path, required=True,
                        help="fresh marker to receive the exact printed runner artifact path")
    parser.add_argument("--wait-seconds", type=int, default=180)
    parser.add_argument("--seconds", type=int, default=5)
    args = parser.parse_args()
    if not 1 <= args.wait_seconds <= 3600 or not 1 <= args.seconds <= 5:
        parser.error("wait must be 1..3600s and capture 1..5s")
    if args.run_file.exists():
        parser.error("run marker must not exist when the watcher starts")
    # sudo's timestamp is tty-scoped on common configurations. The watcher
    # must share the already authenticated tty; never prompt in the background.
    preflight = subprocess.run(["sudo", "-n", "true"], capture_output=True, text=True)
    if preflight.returncode:
        raise RuntimeError("sudo -n unavailable in watcher tty; authenticate there before launch: " + preflight.stderr.strip())
    deadline = time.monotonic() + args.wait_seconds
    run = None
    print("CPU profile watcher armed; publish exact Run artifacts path to", args.run_file, flush=True)
    while time.monotonic() < deadline:
        if run is None:
            try:
                run = run_path(args.run_file)
            except FileNotFoundError:
                time.sleep(0.2)
                continue
        try:
            checkpoints = (run / "checkpoints.jsonl").read_text().splitlines()
            ready = any(json.loads(line).get("stage") == "nonblank-video-source-delivered"
                        for line in checkpoints if line.strip())
            manifest = json.loads((run / "run.json").read_text())
        except (FileNotFoundError, json.JSONDecodeError):
            time.sleep(0.2)
            continue
        pid = target_pid(run, manifest) if ready else None
        if pid is None:
            time.sleep(0.2)
            continue
        out = run / "cpu-profile-private"
        out.mkdir(mode=0o700, exist_ok=False)
        command = ["sudo", "-n", "perf", "record", "-N", "-e", "cpu-clock:u", "-F", "99",
                   "--call-graph", "dwarf,4096", "-p", str(pid), "-o", str(out / "perf.data"),
                   "--", "sleep", str(args.seconds)]
        (out / "command.json").write_text(json.dumps({"command": command, "pid": pid,
                "capture": "nonblank guest video source; running-user CPU samples, diagnostic only"}, indent=2) + "\n")
        with (out / "perf-record.log").open("x") as log:
            result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT)
        data = out / "perf.data"
        if data.exists():
            owner = f"{os.getuid()}:{os.getgid()}"
            subprocess.run(["sudo", "-n", "chown", owner, str(data)], check=True)
            data.chmod(0o600)
        if result.returncode:
            raise RuntimeError(f"perf failed with exit {result.returncode}; see {out / 'perf-record.log'}")
        if not data.is_file() or not data.stat().st_size:
            raise RuntimeError("perf succeeded without a nonempty capture")
        print(f"CPU profile complete: {data} (private)", flush=True)
        return
    raise TimeoutError(f"no nonblank movie process within {args.wait_seconds}s; run={run}")


if __name__ == "__main__":
    main()
