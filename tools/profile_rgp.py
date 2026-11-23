#!/usr/bin/env python3
"""Capture bounded real forest RGP intervals and restore the original AMD policy."""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
SAVED = re.compile(r"RGP capture saved to '([^']+\.rgp)'")
PREFIXES = ("MESA_VK_TRACE", "RADV_THREAD_TRACE", "RADV_SPM_", "ZELDA_RGP_PIPELINE_MAP")


def json_file(path):
    try:
        return json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return None


def host_pid():
    result = subprocess.run(["pgrep", "-f", "^" + re.escape(str(ROOT / "target/release/host")) + " "],
                            text=True, capture_output=True)
    pids = result.stdout.split()
    if len(pids) > 1:
        raise RuntimeError("multiple hosts use this checkout")
    return int(pids[0]) if pids else None


def power_snapshot(device):
    result = {name: (device / name).read_text().strip() for name in
              ("power_dpm_force_performance_level", "pp_power_profile_mode")}
    result["power_caps_uw"] = {str(p): p.read_text().strip()
                             for p in (device / "hwmon").glob("hwmon*/power1_cap")}
    return result


def write_level(path, level):
    completed = subprocess.run(["sudo", "-n", "/usr/bin/tee", str(path)],
                               input=level + "\n", text=True, capture_output=True, timeout=5)
    observed = path.read_text().strip()
    if completed.returncode or observed != level:
        raise RuntimeError(f"DPM write failed: requested={level}, observed={observed}, "
                           f"error={completed.stderr.strip()}")


def open_trace(pid, trace):
    if pid is None:
        return False
    try:
        for fd in (Path("/proc") / str(pid) / "fd").iterdir():
            try:
                if fd.resolve() == trace:
                    return True
            except OSError:
                pass
    except FileNotFoundError:
        pass
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", required=True, type=Path)
    parser.add_argument("--pci", default="0000:2d:00.0")
    parser.add_argument("--profile-peak", action="store_true",
                        help="authorised diagnostic stock profiling state, restored on exit")
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--captures", type=int, choices=range(1, 6), default=3)
    parser.add_argument("--after-input", type=float, default=80)
    parser.add_argument("--spacing", type=float, default=10)
    parser.add_argument("--seconds", type=int, default=180)
    args = parser.parse_args()
    if not re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]", args.pci):
        parser.error("PCI address must name one device")
    if args.after_input < 30 or args.spacing < 2:
        parser.error("capture requires a settled input delay and at least two seconds spacing")
    if host_pid() is not None:
        parser.error("this checkout already has a live host")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/diagnostics" / (stamp + "-rgp-controller")
    out.mkdir(mode=0o700)
    captures = out / "captures"
    captures.mkdir(mode=0o700)
    trigger = out / "capture-now"
    device = Path("/sys/bus/pci/devices") / args.pci
    level = device / "power_dpm_force_performance_level"
    original = power_snapshot(device)
    if args.profile_peak and original["power_dpm_force_performance_level"] != "auto":
        parser.error("profiling intervention requires original auto policy")
    if args.profile_peak:
        permission = subprocess.run(["sudo", "-n", "-l", "/usr/bin/tee", str(level)],
                                    capture_output=True, timeout=5)
        if permission.returncode:
            parser.error("noninteractive permission for this exact DPM node is unavailable")
    state = dict(status="starting", diagnostic_only=True, original_policy=original, events=[],
                 controller_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                 source=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                 boundary="RGP intervals follow host presentation, not necessarily complete guest frames. "
                          "Profiling clocks, gating, trace storage and capture boundaries perturb timing.")
    def save():
        pending = out / "state.pending"
        pending.write_text(json.dumps(state, indent=2) + "\n")
        pending.replace(out / "state.json")
    def event(name, **fields):
        row = dict(event=name, wall_ns=time.time_ns(), monotonic_ns=time.monotonic_ns(), **fields)
        state["events"].append(row)
        save()
        print(json.dumps(row), flush=True)
    print(f"RGP controller artifacts: {out}", flush=True)
    (out / ".keep").write_text("Named consumer: hardware trace analysis and resident-publication validation.\n")
    env = {key: value for key, value in os.environ.items() if not key.startswith(PREFIXES)}
    env.pop("VK_INSTANCE_LAYERS", None)
    env.pop("VK_LOADER_LAYERS_ENABLE", None)
    env.update(MESA_VK_TRACE="rgp", MESA_VK_TRACE_TRIGGER=str(trigger),
               ZELDA_RGP_PIPELINE_MAP=str(out / "pipeline-map"))
    command = ["python3", "tools/run-game.py", "performance", "--private-display",
               "--profile", str(args.profile.resolve()), "--input-delay", "32", "--input-pulses", "3",
               "--seconds", str(args.seconds), "--preparation-seconds", "900",
               "--no-gpu-operation-profile", "--frame-causal-manual",
               "--frame-causal-whole-seconds", "40", "--frame-causal-whole-on-trigger"]
    if args.build:
        command.append("--build")
    before = {p.name for p in (ROOT / "build/diagnostics").iterdir()}
    runner, run, pid = None, None, None
    anchor, causal = None, False
    requested, retained = 0, set()
    reported, log_offset, partial_line = set(), 0, ""
    last_request = 0.0
    changed = False
    def interrupted(number, _frame):
        raise KeyboardInterrupt(f"signal {number}")
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, interrupted)
    try:
        if args.profile_peak:
            changed = True
            write_level(level, "profile_peak")
            event("profiling-policy-set", observed=level.read_text().strip())
        state.update(command=command, status="running")
        save()
        with (out / "runner.log").open("w") as log:
            runner = subprocess.Popen(command, cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT)
            started = time.monotonic()
            while runner.poll() is None:
                now = time.monotonic()
                if now - started > 1200:
                    raise RuntimeError("bounded capture exceeded its controller deadline")
                if run is None:
                    for path in (ROOT / "build/diagnostics").glob("*-performance"):
                        if path.name in before:
                            continue
                        manifest = json_file(path / "run.json")
                        tracing = (manifest or {}).get("instrumentation", {}).get("driver_trace", {})
                        if tracing.get("MESA_VK_TRACE_TRIGGER") == str(trigger):
                            run = path
                            state["run"] = str(run)
                            (run / ".keep").write_text("Named consumer: RGP hardware trace correlation.\n")
                            event("run-found", run=str(run))
                            break
                pid = pid or host_pid()
                if pid is not None and state.get("host_pid") is None:
                    state["host_pid"] = pid
                    event("host-found", pid=pid)
                if run is not None:
                    if anchor is None:
                        try:
                            rows = [json.loads(line) for line in (run / "checkpoints.jsonl").read_text().splitlines()]
                        except (OSError, json.JSONDecodeError):
                            rows = []
                        completed = next((row for row in rows if row.get("stage") == "automatic-input-complete"), None)
                        if completed:
                            anchor = now
                            event("input-complete-observed", checkpoint=completed, poll_bound_seconds=.2)
                    if anchor is not None:
                        elapsed = now - anchor
                        if not causal and elapsed >= args.after_input - 10:
                            (run / "frame-causal-now").touch(exist_ok=False)
                            causal = True
                            event("causal-request", after_input_seconds=elapsed)
                        if (requested < args.captures and len(retained) >= requested
                                and elapsed >= args.after_input and now - last_request >= args.spacing):
                            trigger.touch(exist_ok=False)
                            requested += 1
                            last_request = now
                            event("rgp-request", index=requested, after_input_seconds=elapsed)
                    try:
                        with (run / "game.err").open(errors="replace") as log:
                            log.seek(log_offset)
                            tail = partial_line + log.read()
                            log_offset = log.tell()
                        partial_line = tail.rsplit("\n", 1)[-1]
                        reported.update(SAVED.findall(tail))
                    except OSError:
                        pass
                    for name in sorted(reported):
                        source = Path(name)
                        if name in retained or not source.exists() or open_trace(pid, source):
                            continue
                        if source.stat().st_uid != os.getuid():
                            raise RuntimeError("trace file has a different owner")
                        destination = captures / source.name
                        shutil.move(str(source), destination)
                        retained.add(name)
                        with destination.open("rb") as captured:
                            digest = hashlib.file_digest(captured, "sha256").hexdigest()
                        event("rgp-retained", path=str(destination), bytes=destination.stat().st_size,
                              sha256=digest)
                time.sleep(.2)
            state["runner_exit"] = runner.returncode
    finally:
        for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(number, signal.SIG_IGN)
        if runner is not None and runner.poll() is None:
            runner.terminate()
            try:
                runner.wait(timeout=45)
            except subprocess.TimeoutExpired:
                state["runner_cleanup_pending"] = True
        if changed:
            write_level(level, original["power_dpm_force_performance_level"])
        state["final_policy"] = power_snapshot(device)
        state["policy_restored"] = state["final_policy"] == original
        state.update(captures_requested=requested, captures_retained=len(retained),
                     result=json_file(run / "result.json") if run else None,
                     status="complete" if len(retained) == args.captures and state.get("runner_exit") == 0 else "incomplete")
        save()
        event("finished", status=state["status"], retained=len(retained), restored=state["policy_restored"])
    return 0 if state["status"] == "complete" and state["policy_restored"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
