#!/usr/bin/env python3
"""Attach perf, acknowledge enabled events, then trigger one real-game causal window."""
import argparse
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import threading
import time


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
    run = published[0].resolve()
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
    parser.add_argument("--launch", nargs=argparse.REMAINDER,
                        help="exact unprivileged run-game command, including --frame-causal-manual")
    args = parser.parse_args()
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
    trigger = Path(flags.get("ZELDA_FRAME_CAUSAL_TRIGGER", ""))
    trace = Path(flags.get("ZELDA_FRAME_CAUSAL_TRACE", ""))
    if trigger != run / "frame-causal-now" or trace != run / "frame-causal.tsv":
        parser.error("run must use --frame-causal-manual and its run-local trigger")
    if trigger.exists() or trace.exists() or (run / "result.json").exists():
        parser.error("capture/run already started or finished; refusing to rearm")
    proc_root = Path(f"/proc/{args.pid}")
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
    evidence = dict(pid=args.pid, clock="CLOCK_MONOTONIC", trigger=str(trigger),
                    status="starting", timing_acceptance=False)

    def save():
        metadata.write_text(json.dumps(evidence, indent=2) + "\n")

    save()
    # FIFOs survive sudo's descriptor closing. Opening both ends here prevents
    # open-order deadlocks; only perf writes acknowledgement bytes.
    ctl_path, ack_path = output / "perf-control.fifo", output / "perf-ack.fifo"
    os.mkfifo(ctl_path, 0o600)
    os.mkfifo(ack_path, 0o600)
    ctl_write = os.open(ctl_path, os.O_RDWR | os.O_NONBLOCK)
    ack_read = os.open(ack_path, os.O_RDWR | os.O_NONBLOCK)
    command = ["sudo", "-n", "perf", "record", "-p", str(args.pid), "-e", "cpu-clock:u",
               "-F", "999", "--call-graph", "dwarf,4096", "-k", "mono", "-N", "-B",
               "-D", "-1", "--control", f"fifo:{ctl_path},{ack_path}",
               "-o", str(output / "perf.data")]
    evidence["command"] = command
    perf = None
    try:
        with (output / "perf-record.err").open("x") as errors:
            perf = subprocess.Popen(command, stdout=errors, stderr=errors)

            def control(command):
                os.write(ctl_write, (command + "\n").encode())
                deadline = time.monotonic() + 20
                answer = b""
                # perf's evlist__ctlfd_ack writes sizeof("ack\n"), including
                # the terminating NUL. Consume it too, including split reads.
                expected = b"ack\n\0"
                while len(answer) < len(expected):
                    if perf.poll() is not None:
                        raise RuntimeError(f"perf exited {perf.returncode} before {command} acknowledgement")
                    if time.monotonic() >= deadline:
                        raise TimeoutError(f"perf {command} acknowledgement timed out; causal remains untriggered")
                    if select.select([ack_read], [], [], 0.1)[0]:
                        part = os.read(ack_read, len(expected) - len(answer))
                        if not part:
                            raise RuntimeError("perf acknowledgement pipe closed")
                        answer += part
                if answer != expected:
                    raise RuntimeError(f"unexpected perf acknowledgement: {answer!r}")
                evidence[command + "_ack_ns"] = time.monotonic_ns()
                save()

            control("ping")
            # Use the same scene boundary as the old ten-second movie trigger,
            # but never let this deadline race profiler attachment.
            deadline = time.monotonic() + 60
            ready_at = None
            while ready_at is None or time.monotonic() < ready_at:
                if perf.poll() is not None or not proc_root.exists() or (run / "result.json").exists():
                    raise RuntimeError("game/perf ended before trigger")
                if time.monotonic() >= deadline:
                    raise TimeoutError("first guest present not observed within 60 seconds")
                if ready_at is None:
                    checkpoints = run / "checkpoints.jsonl"
                    if checkpoints.exists() and '"stage": "first-guest-present"' in checkpoints.read_text():
                        ready_at = time.monotonic() + 10
                time.sleep(0.05)
            control("enable")
            # Include a short sampled lead-in; the synchronization proof is the
            # enable acknowledgement, not this delay. Actual sample bounds still
            # need checking against the causal trace after perf exits.
            time.sleep(0.1)
            trigger.touch(exist_ok=False)
            evidence.update(trigger_ns=time.monotonic_ns(), status="triggered")
            save()
            time.sleep(4)
            control("disable")
            perf.send_signal(signal.SIGINT)
            evidence["perf_returncode"] = perf.wait(timeout=15)
            evidence["status"] = "recorded; actual sample/causal overlap awaits verification"
    except BaseException as error:
        evidence.update(status="failed", error=str(error))
        raise
    finally:
        if perf is not None and perf.poll() is None:
            perf.send_signal(signal.SIGINT)
            try:
                perf.wait(timeout=5)
            except subprocess.TimeoutExpired:
                perf.kill()
                perf.wait()
        for fd in (ctl_write, ack_read):
            os.close(fd)
        ctl_path.unlink()
        ack_path.unlink()
        data = output / "perf.data"
        if data.exists():
            # perf alone runs privileged; return only its owned evidence file
            # to the controller user while this TTY's sudo ticket is live.
            try:
                owner = subprocess.run(["sudo", "-n", "chown", "--",
                                        f"{os.getuid()}:{os.getgid()}", str(data)],
                                       capture_output=True, text=True, timeout=10)
                evidence["ownership_returncode"] = owner.returncode
                if owner.returncode:
                    evidence["ownership_error"] = owner.stderr.strip()
                    print(f"Private perf ownership transfer failed: {owner.stderr.strip()}", flush=True)
            except (OSError, subprocess.TimeoutExpired) as error:
                evidence["ownership_error"] = str(error)
                print(f"Private perf ownership transfer failed: {error}", flush=True)
        save()
    print(metadata, flush=True)
    if runner is not None:
        raise SystemExit(runner.wait())


if __name__ == "__main__":
    main()
