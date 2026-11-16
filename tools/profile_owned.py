"""Bounded official perf sampling of the runner's own child, without attach privileges."""
import contextlib
import json
import math
import os
from pathlib import Path
import sys
import time

from profile_recording import Recording, export_recordings


def arguments(parser):
    parser.add_argument("--profile-owned-child", action="store_true",
                        help="launch this run's host under unprivileged perf, then collect one or two acknowledged four-second CPU windows")
    parser.add_argument("--profile-after-present", type=float, action="append",
                        help="owned-child profile delay after first displayed present; repeat for two separate four-second windows (default: 35 seconds)")
    parser.add_argument("--profile-stack-bytes", type=int, default=32768,
                        help="owned-child DWARF stack bytes: 4096..65528, multiple of 8 (default: 32768)")


def validate(parser, args):
    if not args.profile_owned_child:
        return
    if args.mode != "performance" or not args.frame_causal_manual:
        parser.error("--profile-owned-child requires performance mode and --frame-causal-manual")
    if args.frame_causal_whole_seconds is not None:
        parser.error("--profile-owned-child requires bounded windows")
    delays = args.profile_after_present or [35]
    if len(delays) > 2 or any(not math.isfinite(delay) or delay < 0 for delay in delays):
        parser.error("--profile-after-present accepts one or two finite nonnegative delays")
    if any(later - earlier < 6 for earlier, later in zip(delays, delays[1:])):
        parser.error("owned-child windows must be ordered and at least six seconds apart")
    if not 4096 <= args.profile_stack_bytes <= 65528 or args.profile_stack_bytes % 8:
        parser.error("--profile-stack-bytes must be 4096..65528 and a multiple of 8")
    if (args.seconds if args.seconds is not None else 60) < delays[-1] + 6:
        parser.error("owned-child profiling needs six seconds after its capture delay for recording and causal draining")


def capture(args, run, command):
    if not args.profile_owned_child:
        return contextlib.nullcontext(None)
    return Capture(run, command, args.profile_after_present or [35], args.profile_stack_bytes)


class Capture:
    def __init__(self, run, command, delays, stack):
        self.run = run
        self.host = Path(command[0]).resolve(strict=True)
        self.output = run / "cpu-profile-private"
        self.output.mkdir(mode=0o700, exist_ok=False)
        self.trigger = run / "frame-causal-now"
        self.trace = run / "frame-causal.tsv"
        if self.trigger.exists() or self.trace.exists():
            raise RuntimeError("owned-child profile refuses an already started causal capture")
        self.metadata = self.output / "synchronization.json"
        self.evidence = dict(pid=None, clock="CLOCK_MONOTONIC", trigger=str(self.trigger),
                             status="starting", timing_acceptance=False,
                             capture_shape="perf-owned-host-child", perf_unprivileged=True,
                             after_present_seconds=delays[0], perf_stack_bytes=stack,
                             whole_run=False, cpu_only=True, recordings={"perf": {}},
                             windows=[dict(after_present_seconds=delay, status="pending",
                                           causal_trigger=index == 0)
                                      for index, delay in enumerate(delays)])
        self.recording = Recording(
            self.output, "perf", ["-e", "cpu-clock:u", "-F", "999",
                                  "--call-graph", f"dwarf,{stack}"],
            self.evidence["recordings"]["perf"], self.save, privileged=False)
        # The small exec adapter restores the host's ordinary output files.
        # Perf diagnostics stay separate, and perf remains the host's parent.
        self.recording.command += ["--", sys.executable, str(Path(__file__).resolve()),
                                   "--exec-host", str(run), *command]
        self.command = self.recording.command
        self.enabled_at = None
        self.disabled = False
        self.window_index = 0

    def save(self):
        self.metadata.write_text(json.dumps(self.evidence, indent=2) + "\n")

    def __enter__(self):
        self.save()
        try:
            self.recording.prepare()
        except BaseException:
            self.recording.close()
            raise
        return self

    def started(self, process):
        self.recording.process = process
        self.recording.control("ping")
        self.evidence["status"] = "armed; events disabled until the displayed-scene delay"
        self.save()

    def observe(self, pid, present, elapsed):
        if self.disabled or pid is None or present is None:
            return
        window = self.evidence["windows"][self.window_index]
        if self.enabled_at is None:
            if elapsed - present < window["after_present_seconds"]:
                return
            proc = Path(f"/proc/{pid}")
            expected = f"ZELDA_FRAME_CAUSAL_TRIGGER={self.trigger}".encode()
            if (self.evidence["pid"] not in (None, pid) or
                    proc.stat().st_uid != os.getuid() or
                    (proc / "exe").resolve() != self.host or
                    expected not in (proc / "environ").read_bytes().split(b"\0")):
                raise RuntimeError("profile target does not own this run's executable and causal trigger")
            self.evidence["pid"] = pid
            self.recording.control("enable")
            window.update(enable_ack_ns=self.recording.evidence["enable_ack_ns"],
                          status="recording")
            if window["causal_trigger"]:
                self.trigger.touch(exist_ok=False)
                self.evidence["trigger_ns"] = time.monotonic_ns()
            self.enabled_at = time.monotonic()
            self.evidence["status"] = "recording acknowledged window"
            self.save()
        elif time.monotonic() - self.enabled_at >= 4:
            self.recording.control("disable")
            window.update(disable_ack_ns=self.recording.evidence["disable_ack_ns"],
                          status="recorded; actual sample overlap awaits verification")
            self.window_index += 1
            self.enabled_at = None
            self.disabled = self.window_index == len(self.evidence["windows"])
            self.evidence["status"] = ("recorded; actual sample/causal overlap awaits verification"
                                       if self.disabled else "armed; events disabled between windows")
            self.save()
            # Keep the disabled perf parent alive until the real game exits.
            # Ending a workload profiler early can also terminate its child.

    def __exit__(self, kind, error, traceback):
        if error is not None:
            self.evidence.update(status="failed", error=str(error))
        elif not self.disabled:
            self.evidence["status"] = "incomplete; game ended before the bounded capture finished"
        try:
            self.recording.close()
        finally:
            self.save()
            export_recordings([self.recording])


def exec_host(run, command):
    manifest = json.loads((run / "run.json").read_text())
    expected = Path(manifest["executable"]["path"]).resolve(strict=True)
    if not command or Path(command[0]).resolve(strict=True) != expected:
        raise RuntimeError("owned-child exec does not match the runner's exact executable")
    if os.environ.get("ZELDA_FRAME_CAUSAL_TRIGGER") != str(run / "frame-causal-now"):
        raise RuntimeError("owned-child exec does not own this run's causal trigger")
    for fd, name in ((1, "game.out"), (2, "game.err")):
        opened = os.open(run / name, os.O_WRONLY | os.O_APPEND)
        try:
            os.dup2(opened, fd)
        finally:
            os.close(opened)
    os.execv(str(expected), command)


if __name__ == "__main__":
    if len(sys.argv) < 4 or sys.argv[1] != "--exec-host":
        raise SystemExit("profile_owned.py is launched by run-game.py --profile-owned-child")
    exec_host(Path(sys.argv[2]), sys.argv[3:])
