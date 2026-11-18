#!/usr/bin/env python3
"""Attach perf, acknowledge enabled events, then trigger one real-game causal window."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import threading
import time

from profile_recording import Pressure, Recording, export_recordings


def launch(command):
    """Consume the runner's own path publication, without a human relay."""
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, bufsize=1)
    published = []

    def forward():
        for line in child.stdout:
            print(line, end="", flush=True)
            if line.startswith("Run artifacts: "):
                published.append(Path(line.removeprefix("Run artifacts: ").strip()))

    # Keep forwarding through the runner's normal budget even if profiling fails;
    # exiting early would close its stdout pipe and could disrupt the game.
    threading.Thread(target=forward).start()
    deadline = time.monotonic() + 120
    while not published:
        if child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("runner exited or did not publish a run path within 120 seconds")
        time.sleep(0.05)
    # Trigger flags retain the runner's published spelling, including a linked
    # diagnostics directory. Resolving that alias here changes the PID key.
    run = published[0].absolute()
    expected = f"ZELDA_FRAME_CAUSAL_TRIGGER={run / 'frame-causal-now'}".encode()
    while time.monotonic() < deadline and child.poll() is None:
        for proc in Path("/proc").iterdir():
            if not proc.name.isdecimal():
                continue
            try:
                if ((proc / "exe").resolve().name == "host" and
                        expected in (proc / "environ").read_bytes().split(b"\0")):
                    return run, int(proc.name), child
            except (OSError, RuntimeError):
                continue
        time.sleep(0.05)
    raise RuntimeError("no live host with this run's exact trigger found")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", nargs="?", type=Path)
    parser.add_argument("pid", nargs="?", type=int, help="exact live host PID from this run")
    parser.add_argument("--wait-evidence", action="store_true",
                        help="collect deep CPU/futex stacks and system scheduler wake/switch events in the same bounded window")
    parser.add_argument("--whole-run", action="store_true",
                        help="profile CPU and process scheduler continuously until the game exits")
    parser.add_argument("--cpu-only", action="store_true",
                        help="with --whole-run: omit scheduler events; retain CPU stacks, pressure and frame timeline")
    parser.add_argument("--perf-unprivileged", action="store_true",
                        help="sample this user's host with cpu-clock:u without sudo; excludes scheduler/futex events")
    parser.add_argument("--perf-stack-bytes", type=int, metavar="BYTES",
                        help="CPU DWARF stack bytes: 4096..65528, multiple of 8 (default: 4096, or 16384 with --wait-evidence)")
    parser.add_argument("--record-window", action="store_true",
                        help="record the game window during a whole-run capture")
    parser.add_argument("--record-seconds", type=float, default=61,
                        help="stop window recording this many seconds after first present (default: 61)")
    parser.add_argument("--after-present", type=float, default=10,
                        help="seconds after first guest present before capture (default: 10)")
    parser.add_argument("--launch", nargs=argparse.REMAINDER,
                        help="exact unprivileged run-game command, including --frame-causal-manual")
    args = parser.parse_args()
    if args.after_present < 0:
        parser.error("--after-present must be nonnegative")
    if args.whole_run and args.wait_evidence:
        parser.error("--whole-run and --wait-evidence are separate captures")
    if args.cpu_only and not args.whole_run:
        parser.error("--cpu-only requires --whole-run")
    if args.perf_unprivileged and (args.wait_evidence or (args.whole_run and not args.cpu_only)):
        parser.error("--perf-unprivileged supports CPU sampling only; omit --wait-evidence and use --cpu-only with --whole-run")
    if args.perf_stack_bytes is not None and (not 4096 <= args.perf_stack_bytes <= 65528 or args.perf_stack_bytes % 8):
        parser.error("--perf-stack-bytes must be 4096..65528 and a multiple of 8")
    if args.record_window and (not args.whole_run or args.record_seconds <= 0):
        parser.error("--record-window requires --whole-run and positive --record-seconds")
    runner = None
    if args.launch:
        if args.run or args.pid:
            parser.error("--launch cannot be combined with run/pid")
        if "--frame-causal-manual" not in args.launch:
            parser.error("launched runner requires --frame-causal-manual")
        args.run, args.pid, runner = launch(args.launch)
    elif args.run is None or args.pid is None:
        parser.error("provide run and pid, or --launch COMMAND...")
    run = args.run.resolve(strict=True)
    manifest = json.loads((run / "run.json").read_text())
    flags = manifest["flags"]
    if args.whole_run and not flags.get("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS"):
        parser.error("--whole-run requires a configured whole-run frame trace")
    trigger = Path(flags.get("ZELDA_FRAME_CAUSAL_TRIGGER", ""))
    trace = Path(flags.get("ZELDA_FRAME_CAUSAL_TRACE", ""))
    if trigger.resolve() != run / "frame-causal-now" or trace.resolve() != run / "frame-causal.tsv":
        parser.error("run must use --frame-causal-manual and its run-local trigger")
    if trigger.exists() or trace.exists() or (run / "result.json").exists():
        parser.error("capture/run already started or finished; refusing to rearm")
    proc_root = Path(f"/proc/{args.pid}")
    if args.perf_unprivileged and proc_root.stat().st_uid != os.getuid():
        parser.error("--perf-unprivileged requires a host owned by the current user")
    live_flags = (proc_root / "environ").read_bytes().split(b"\0")
    if f"ZELDA_FRAME_CAUSAL_TRIGGER={trigger}".encode() not in live_flags:
        parser.error("PID does not own this run's causal trigger")
    if (proc_root / "exe").resolve().name != "host":
        parser.error("PID is not the game host")
    output = run / "cpu-profile-private"
    output.mkdir(mode=0o700, exist_ok=True)
    output.chmod(0o700)
    metadata = output / "synchronization.json"
    if metadata.exists():
        parser.error("synchronization already attempted for this run")
    stack = args.perf_stack_bytes if args.perf_stack_bytes is not None else (16384 if args.wait_evidence else 4096)
    evidence = dict(pid=args.pid, clock="CLOCK_MONOTONIC", trigger=str(trigger),
                    status="starting", timing_acceptance=False,
                    after_present_seconds=args.after_present, whole_run=args.whole_run,
                    cpu_only=args.cpu_only, perf_unprivileged=args.perf_unprivileged,
                    perf_stack_bytes=stack)

    def save():
        metadata.write_text(json.dumps(evidence, indent=2) + "\n")

    save()
    configurations = [("perf", ["-p", str(args.pid), "-e", "cpu-clock:u",
                                 "-F", "199" if args.whole_run else "999", "--call-graph", f"dwarf,{stack}"])]
    if args.perf_unprivileged:
        configurations[0][1].append("--user-callchains")
    if args.whole_run and not args.cpu_only:
        configurations.append(("scheduler", ["-p", str(args.pid), "-e", "sched:sched_switch",
                                             "-e", "sched:sched_waking", "-e", "sched:sched_wakeup"]))
    if args.wait_evidence:
        configurations += [
            ("futex", ["-p", str(args.pid), "-e", "syscalls:sys_enter_futex",
                       "-e", "syscalls:sys_exit_futex"]),
            ("futex-wait-stacks", ["-p", str(args.pid), "-e", "syscalls:sys_enter_futex",
                                   "--filter", "val == 2 && (op == 0 || op == 128 || op == 9 || op == 137 || op == 265 || op == 393)",
                                   "--call-graph", "dwarf,16384"]),
            ("scheduler", ["-a", "-e", "sched:sched_switch", "-e", "sched:sched_waking",
                           "-e", "sched:sched_wakeup"]),
        ]
    evidence["recordings"] = {name: {} for name, _ in configurations}
    recordings = [Recording(output, name, arguments, evidence["recordings"][name], save,
                            privileged=not args.perf_unprivileged)
                  for name, arguments in configurations]
    pressure = Pressure(args.pid, output / "cpu-pressure.jsonl") if args.wait_evidence or args.whole_run else None
    video = None
    try:
        for recording in recordings:
            recording.start()
        if args.whole_run:
            pressure.start()
            for recording in reversed(recordings):
                recording.control("enable")
            if args.record_window:
                from profile_video import Video
                video = Video(run, args.pid)
                video.start()
        deadline, ready_at = time.monotonic() + 60, None
        while ready_at is None or time.monotonic() < ready_at:
            if any(r.process.poll() is not None for r in recordings) or not proc_root.exists() or (run / "result.json").exists():
                raise RuntimeError("game/perf ended before trigger")
            if time.monotonic() >= deadline:
                raise TimeoutError("first guest present not observed within 60 seconds")
            if ready_at is None:
                checkpoints = run / "checkpoints.jsonl"
                if checkpoints.exists() and '"stage": "first-guest-present"' in checkpoints.read_text():
                    ready_at = time.monotonic() + args.after_present
            time.sleep(0.05)
        if pressure and not args.whole_run:
            pressure.start()
        # Enable scheduler and wait evidence before CPU sampling and the trigger.
        if not args.whole_run:
            for recording in reversed(recordings):
                recording.control("enable")
        time.sleep(0.1)
        trigger.touch(exist_ok=False)
        evidence.update(trigger_ns=time.monotonic_ns(), status="triggered")
        save()
        if args.whole_run:
            while proc_root.exists() and not (run / "result.json").exists():
                if video and time.monotonic() >= ready_at - args.after_present + args.record_seconds:
                    evidence["window_recording"] = video.close()
                    video = None
                    save()
                if any(r.process.poll() is not None for r in recordings):
                    evidence["profiler_ended_before_result"] = True
                    break
                time.sleep(0.1)
        else:
            time.sleep(4)
        for recording in recordings:
            if recording.process.poll() is None:
                try:
                    recording.control("disable")
                except RuntimeError:
                    if not args.whole_run or recording.process.poll() != 0:
                        raise
                    evidence["profiler_exited_during_disable"] = recording.name
        evidence["status"] = "recorded; actual sample/causal overlap awaits verification"
    except BaseException as error:
        evidence.update(status="failed", error=str(error))
        raise
    finally:
        try:
            if video:
                evidence["window_recording"] = video.close()
        finally:
            try:
                if pressure:
                    pressure.close()
            finally:
                try:
                    for recording in recordings:
                        recording.close()
                finally:
                    save()
                    export_recordings(recordings)
    print(metadata, flush=True)
    if runner is not None:
        raise SystemExit(runner.wait())


if __name__ == "__main__":
    main()
