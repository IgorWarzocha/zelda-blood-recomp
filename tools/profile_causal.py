#!/usr/bin/env python3
"""Attach perf to one real-game window, optionally triggering its causal capture."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import threading
import time

from profile_recording import Pressure, Recording, decoder_configuration, export_recordings


LOAD_EDGE_SLACK_SECONDS = 2
# Forest layout after the third A press: load (~15 s), pan, one contiguous clean
# steady window, then the profiled/traced window last so it cannot dent the FPS.
FOREST_SECONDS = 95
FOREST_PROFILE_AFTER_LOAD = 78.0


def default_perf_decoder():
    candidate = Path.home() / ".local/bin/perf-zelda-unwind"
    if candidate.is_file() and os.access(candidate, os.X_OK):
        return str(candidate)
    return "perf"


def forest_launch_command(extra, *, causal=True):
    extra = list(extra or [])
    if extra[:1] == ["--"]:
        extra = extra[1:]
    if extra and (Path(extra[0]).name in ("python", "python3", "env", "run-game.py")
                  or extra[0] == sys.executable):
        return extra
    static_only = "--static" in extra
    if static_only:
        extra = [arg for arg in extra if arg != "--static"]
    command = [sys.executable, str(Path(__file__).with_name("run-game.py")),
               "performance", "--build", "--private-display", "--seconds", str(FOREST_SECONDS)]
    if not static_only and "--pan-360" not in extra:
        command.append("--pan-360")
    if causal:
        command.append("--frame-causal-manual")
    if "--seconds" in extra or any(arg.startswith("--seconds=") for arg in extra):
        idx = command.index("--seconds")
        del command[idx:idx + 2]
    if "--visible-gamescope" in extra and "--private-display" in command:
        command.remove("--private-display")
    if ("--host-executable" in extra or any(arg.startswith("--host-executable=") for arg in extra)) and "--build" in command:
        command.remove("--build")
    if "--no-build" in extra:
        if "--build" in command:
            command.remove("--build")
        extra = [arg for arg in extra if arg != "--no-build"]
    if "--frame-causal-manual" in extra and "--frame-causal-manual" in command:
        command.remove("--frame-causal-manual")
    return command + extra


def load_edge(run, pid):
    """Only the runner's third authenticated A press defines the Load cut."""
    try:
        rows = (run / "input.log").read_text().splitlines()
    except FileNotFoundError:
        return None
    for line in rows:
        if not line.startswith("{"):
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue  # The final line may still be getting written.
        if (event.get("host_pid") == pid and event.get("press") == 3
                and event.get("buttons") == "A"):
            return event["monotonic_ns"]
    return None


def launch(command, *, causal=True):
    """Consume the runner's own path publication, without a human relay."""
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             env=dict(os.environ, ZELDA_GUEST_ORDINARY_RX="1"), text=True, bufsize=1)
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
    # A source build or automatic prewarm is not a missing host. Start PID
    # discovery after Cargo and prewarm finish rather than burning the watchdog.
    if "--build" in command:
        built = run / "build-result.json"
        while not built.is_file():
            if child.poll() is not None:
                raise RuntimeError(f"runner exited during host build: {run}")
            time.sleep(.2)
        deadline = time.monotonic() + 120
    prewarm_lock = run / "prewarm.lock"
    expected = (f"ZELDA_FRAME_CAUSAL_TRIGGER={run / 'frame-causal-now'}" if causal
                else f"ZELDA_LIVE_INPUT={run / 'live-input.txt'}").encode()
    executable = None
    while time.monotonic() < deadline and child.poll() is None:
        if prewarm_lock.exists():
            deadline = time.monotonic() + 120
            time.sleep(0.2)
            continue
        if executable is None:
            try:
                manifest = json.loads((run / "run.json").read_text())
                executable = Path(manifest["executable"]["path"]).resolve(strict=True)
            except (FileNotFoundError, KeyError, json.JSONDecodeError):
                # The runner publishes the manifest before and after the build.
                time.sleep(0.05)
                continue
        for proc in Path("/proc").iterdir():
            if not proc.name.isdecimal():
                continue
            try:
                if ((proc / "exe").resolve() == executable and
                        expected in (proc / "environ").read_bytes().split(b"\0")):
                    return run, int(proc.name), child
            except (OSError, RuntimeError):
                continue
        time.sleep(0.05)
    raise RuntimeError("no live host with this run's exact ownership route found")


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
                        help="sample this user's host with cpu-clock:u without sudo (default)")
    parser.add_argument("--privileged", action="store_true",
                        help="use sudo perf record (required for --wait-evidence, --perf-include-kernel, or --whole-run scheduler events)")
    parser.add_argument("--perf-include-kernel", action="store_true",
                        help="sample user and kernel CPU with the existing PID-scoped sudo recorder; requires --privileged")
    parser.add_argument("--perf-switch-events", action="store_true",
                        help="retain PID-scoped host context switches beside CPU samples (no system scheduler tracepoints)")
    parser.add_argument("--perf-decoder", default=default_perf_decoder(), metavar="BINARY",
                        help="offline perf script binary (default: ~/.local/bin/perf-zelda-unwind if installed, else perf)")
    parser.add_argument("--perf-unwind-style", choices=("libdw", "libunwind"),
                        help="require this compiled-in decoder backend (default: prefer libunwind)")
    parser.add_argument("--perf-stack-bytes", type=int, metavar="BYTES",
                        help="CPU DWARF stack bytes: 4096..65528, multiple of 8 (default: 4096, or 16384 with --wait-evidence)")
    parser.add_argument("--after-present", type=float,
                        help="seconds after first guest present before capture (default: 10)")
    parser.add_argument("--after-load", type=float, metavar="SECONDS",
                        help="arm after the verified third automatic A press, not first present")
    parser.add_argument("--play-now", action="store_true",
                        help="attach immediately to a running zelda play --log session")
    parser.add_argument("--sample-seconds", type=float, metavar="SECONDS",
                        help="CPU sample duration with --after-load or --play-now (1..120 seconds)")
    parser.add_argument("--no-causal-trigger", action="store_true",
                        help="with --after-load and --sample-seconds: sample CPU without causal instrumentation; omit runner causal flags")
    parser.add_argument("--guest-ips-only", action="store_true",
                        help="sample direct IPs with no stacks; qualify only the admitted Rust guest ELF")
    parser.add_argument("--forest", action="store_true",
                        help="full Forest benchmark: auto-prewarmed, 360-degree camera pan + steady-state perf & causal capture + unified summary (pass extra runner flags after -- or --launch)")
    parser.add_argument("--launch", nargs=argparse.REMAINDER,
                        help="exact unprivileged run-game command (or extra run-game flags with --forest); needs --frame-causal-manual unless --no-causal-trigger")
    raw_argv = sys.argv[1:]
    forest_extra = None
    if "--forest" in raw_argv and "--" in raw_argv and "--launch" not in raw_argv:
        split = raw_argv.index("--")
        forest_extra = raw_argv[split + 1:]
        raw_argv = raw_argv[:split]
    args = parser.parse_args(raw_argv)
    if args.perf_unprivileged and args.privileged:
        parser.error("cannot combine --perf-unprivileged and --privileged")
    args.perf_unprivileged = not args.privileged
    if args.forest:
        if args.run or args.pid:
            parser.error("--forest launches run-game.py and cannot be combined with run/pid")
        if args.after_load is None:
            args.after_load = FOREST_PROFILE_AFTER_LOAD
        if args.sample_seconds is None:
            args.sample_seconds = 10.0
        args.launch = forest_launch_command(
            forest_extra if forest_extra is not None else args.launch,
            causal=not args.no_causal_trigger,
        )
    if args.after_present is not None and (
            not math.isfinite(args.after_present) or args.after_present < 0):
        parser.error("--after-present must be nonnegative")
    load_mode = args.after_load is not None
    if args.play_now and (args.launch or load_mode or args.after_present is not None
                          or args.whole_run or args.privileged or args.no_causal_trigger):
        parser.error("--play-now requires direct unprivileged attachment without another trigger")
    bounded = load_mode or args.play_now
    if load_mode and (not math.isfinite(args.after_load) or not 0 <= args.after_load <= 245
                      or args.after_present is not None or args.whole_run or args.wait_evidence
                      or (not args.perf_unprivileged and not args.no_causal_trigger)):
        parser.error("--after-load needs bounded unprivileged sampling or --no-causal-trigger; excludes --after-present")
    if args.sample_seconds is not None and (
            not bounded or not math.isfinite(args.sample_seconds)
            or not 1 <= args.sample_seconds <= 120):
        parser.error("--sample-seconds requires --after-load or --play-now and 1..120 seconds")
    if args.no_causal_trigger and (not load_mode or args.sample_seconds is None):
        parser.error("--no-causal-trigger requires --after-load and explicit --sample-seconds")
    if args.guest_ips_only and (not args.no_causal_trigger or not args.perf_unprivileged
                               or args.perf_stack_bytes is not None):
        parser.error("--guest-ips-only needs unprivileged CPU-only Load sampling without stacks")
    args.after_present = 10 if args.after_present is None and not bounded else args.after_present
    if args.whole_run and args.wait_evidence:
        parser.error("--whole-run and --wait-evidence are separate captures")
    if args.cpu_only and not args.whole_run:
        parser.error("--cpu-only requires --whole-run")
    if args.perf_include_kernel and args.perf_unprivileged:
        parser.error("--perf-include-kernel requires --privileged")
    if args.perf_unprivileged and (args.wait_evidence or (args.whole_run and not args.cpu_only)):
        parser.error("unprivileged sampling supports CPU only; pass --privileged for --wait-evidence or scheduler events, or --cpu-only with --whole-run")
    if args.perf_stack_bytes is not None and (not 4096 <= args.perf_stack_bytes <= 65528 or args.perf_stack_bytes % 8):
        parser.error("--perf-stack-bytes must be 4096..65528 and a multiple of 8")
    try:
        decoder = decoder_configuration(args.perf_decoder, args.perf_unwind_style)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.error(str(error))
    runner = None
    if args.launch:
        if args.run or args.pid:
            parser.error("--launch cannot be combined with run/pid")
        if not args.no_causal_trigger and "--frame-causal-manual" not in args.launch:
            parser.error("launched runner requires --frame-causal-manual")
        args.run, args.pid, runner = launch(args.launch, causal=not args.no_causal_trigger)
    elif args.run is None or args.pid is None:
        parser.error("provide run and pid, or --launch COMMAND...")
    run = args.run.resolve(strict=True)
    manifest = json.loads((run / "run.json").read_text())
    if args.play_now != (manifest.get("mode") == "play"):
        parser.error("interactive play logs require direct --play-now attachment")
    flags = manifest["flags"]
    whole_at_load = (flags.get("ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER") == "1"
                     and flags.get("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS"))
    if load_mode and (manifest["mode"] != "performance" or manifest["input_pulses"] != 3
                      or manifest.get("frame_capture") is not None
                      or (flags.get("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS") and not whole_at_load)):
        parser.error("--after-load needs performance --input-pulses 3 and no frame dumps; causal captures must start on trigger")
    if args.whole_run and not flags.get("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS"):
        parser.error("--whole-run requires a configured whole-run frame trace")
    if args.no_causal_trigger:
        if any(flags.get(name) for name in ("ZELDA_FRAME_CAUSAL_TRACE",
                                           "ZELDA_FRAME_CAUSAL_TRIGGER",
                                           "ZELDA_FRAME_CAUSAL_WHOLE_SECONDS")):
            parser.error("--no-causal-trigger requires a runner without causal capture flags")
        trigger, trace = args.run / "frame-causal-now", args.run / "frame-causal.tsv"
    else:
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
    if args.no_causal_trigger:
        if any(flag.startswith(b"ZELDA_FRAME_CAUSAL_TRACE=") for flag in live_flags):
            parser.error("live host has causal instrumentation configured")
    elif f"ZELDA_FRAME_CAUSAL_TRIGGER={trigger}".encode() not in live_flags:
        parser.error("PID does not own this run's causal trigger")
    if (proc_root / "exe").resolve() != Path(manifest["executable"]["path"]).resolve(strict=True):
        parser.error("PID does not match the runner's recorded executable")
    guest = manifest["native_code"]
    if args.guest_ips_only and guest.get("product", {}).get("backend") != "rust-native":
        parser.error("--guest-ips-only requires the runner's Rust-native product receipt")
    guest_path = Path(guest["path"])
    companion = guest.get("hot_rx_sidecar") or (
        guest_path.suffix == ".so" and guest_path.with_suffix(".so.hot-rx").is_file())
    live_hot_rx = any(line.endswith(" [anon:zelda-guest-hot-rx]")
                      for line in (proc_root / "maps").read_text().splitlines())
    if live_hot_rx or (companion and b"ZELDA_GUEST_ORDINARY_RX=1" not in live_flags):
        parser.error("symbolized CPU profile requires a fresh run with ZELDA_GUEST_ORDINARY_RX=1")
    if bounded:
        process_start_ticks = int((proc_root / "stat").read_text().rsplit(")", 1)[1].split()[19])
        with (proc_root / "exe").open("rb") as executable:
            host_sha256 = hashlib.file_digest(executable, "sha256").hexdigest()
        if host_sha256 != manifest["executable"]["sha256"]:
            parser.error("live host differs from the recorded executable")
        if load_mode and f"ZELDA_LIVE_INPUT={args.run / 'live-input.txt'}".encode() not in live_flags:
            parser.error("live host does not own the runner's automatic input route")
    output = run / "cpu-profile-private"
    output.mkdir(mode=0o700, exist_ok=True)
    output.chmod(0o700)
    metadata = output / "synchronization.json"
    if metadata.exists():
        parser.error("synchronization already attempted for this run")
    stack = args.perf_stack_bytes if args.perf_stack_bytes is not None else (16384 if args.wait_evidence else 4096)
    cpu_event = "cpu-clock" if args.perf_include_kernel else "cpu-clock:u"
    evidence = dict(pid=args.pid, clock="CLOCK_MONOTONIC",
                    trigger=None if args.no_causal_trigger else str(trigger),
                    causal_configured=not args.no_causal_trigger,
                    status="starting", timing_acceptance=False,
                    after_present_seconds=args.after_present, whole_run=args.whole_run,
                    cpu_only=args.cpu_only, perf_unprivileged=args.perf_unprivileged,
                    no_causal_trigger=args.no_causal_trigger, causal_triggered=False,
                    perf_include_kernel=args.perf_include_kernel, cpu_event=cpu_event,
                    perf_switch_events=args.perf_switch_events,
                    perf_stack_bytes=None if args.guest_ips_only else stack, decoder=decoder)
    if not args.guest_ips_only:
        from profile_maps import snapshot_host
        evidence["host_snapshot"] = snapshot_host(proc_root, output, manifest["executable"]["sha256"])
    duration = int(whole_at_load) if whole_at_load else 4
    if bounded:
        duration = args.sample_seconds or (min(120, int(whole_at_load) + 8)
                                           if whole_at_load else duration)
        evidence.update(host_sha256=host_sha256, after_load_seconds=args.after_load,
                        sample_seconds=duration, process_start_ticks=process_start_ticks,
                        attachment_policy="play-now" if args.play_now else "sampling-edge",
                        sampling_scope="host threads and children forked after attachment")

    def save():
        metadata.write_text(json.dumps(evidence, indent=2) + "\n")

    save()
    configurations = [("perf", ["-p", str(args.pid), "-e", cpu_event,
                                 "-F", "199" if args.whole_run or bounded else "999"])]
    if args.perf_switch_events:
        configurations[0][1].append("--switch-events")
    if not args.guest_ips_only:
        configurations[0][1].extend(["--call-graph", f"dwarf,{stack}"])
    if args.perf_unprivileged and not args.guest_ips_only:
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
    runner_returncode = None
    failure = None
    try:
        if not bounded:
            for recording in recordings:
                recording.start()
        if args.whole_run:
            pressure.start()
            for recording in reversed(recordings):
                recording.control("enable")
        if args.play_now:
            deadline = ready_at = time.monotonic()
        else:
            deadline, ready_at = time.monotonic() + float(manifest["preparation_seconds"]), None
        if load_mode:
            deadline += float(manifest["input_delay"]) + 30
        while ready_at is None or time.monotonic() < ready_at:
            if any(r.process is not None and r.process.poll() is not None for r in recordings) or not proc_root.exists() or (run / "result.json").exists():
                raise RuntimeError("game/perf ended before trigger")
            if ready_at is None and time.monotonic() >= deadline:
                raise TimeoutError("configured capture edge did not arrive within the owned run budget")
            if ready_at is None:
                if load_mode:
                    if (edge := load_edge(run, args.pid)) is not None:
                        ready_at = edge / 1e9 + args.after_load
                        if time.monotonic() - ready_at > LOAD_EDGE_SLACK_SECONDS:
                            raise RuntimeError("missed the requested Load window; refusing a late arm")
                        evidence["load_ns"] = edge
                        save()
                else:
                    checkpoints = run / "checkpoints.jsonl"
                    if checkpoints.exists() and '"stage": "first-guest-present"' in checkpoints.read_text():
                        ready_at = time.monotonic() + args.after_present
            time.sleep(0.05)
        # A direct origin sample does not synchronize against a frame event.
        # Record its actual interval, without racing a causal trigger deadline.
        attach_slack = 8 if args.guest_ips_only else LOAD_EDGE_SLACK_SECONDS
        attach_deadline = ready_at + attach_slack if load_mode else None
        if bounded:
            # Synthesize existing tasks/maps at the measured phase. The normal
            # ping and enable acknowledgements still precede the causal trigger.
            current_start = int((proc_root / "stat").read_text().rsplit(")", 1)[1].split()[19])
            if current_start != process_start_ticks:
                raise RuntimeError("host incarnation changed before sampling attachment")
            evidence["attach_begin_ns"] = time.monotonic_ns()
            if attach_deadline is not None:
                evidence["attach_deadline_ns"] = round(attach_deadline * 1e9)
            for recording in recordings:
                recording.start(deadline=attach_deadline)
            evidence["attach_ready_ns"] = time.monotonic_ns()
            save()
        # Keep the independent loaded-owner receipt for exact direct-IP
        # attribution even when the selected DWARF unwinder cannot recover callers.
        from profile_maps import capture as capture_maps
        maps_key = "maps_at_sampling" if args.no_causal_trigger else "maps_at_trigger"
        evidence[maps_key] = capture_maps(
            args.pid, output, only_path=guest["path"] if args.guest_ips_only else None)
        save()
        if bounded and evidence[maps_key]["status"] != "captured":
            raise RuntimeError("live map receipt unavailable at the requested sampling window")
        if pressure and not args.whole_run:
            pressure.start()
        # Enable scheduler and wait evidence before CPU sampling and the trigger.
        if not args.whole_run:
            for recording in reversed(recordings):
                recording.control("enable", deadline=attach_deadline)
        if not bounded:
            time.sleep(0.1)
        if load_mode and time.monotonic() >= attach_deadline:
            raise RuntimeError("profiler missed the requested Load window before trigger")
        evidence["sample_begin_ns"] = time.monotonic_ns()
        if args.no_causal_trigger:
            if trigger.exists() or trace.exists():
                raise RuntimeError("causal capture started before CPU-only sampling")
            evidence["status"] = "sampling CPU only; causal capture unconfigured"
        else:
            trigger.touch(exist_ok=False)
            evidence.update(trigger_ns=time.monotonic_ns(), causal_triggered=True,
                            status="triggered")
        save()
        if args.whole_run:
            while proc_root.exists() and not (run / "result.json").exists():
                if any(r.process is not None and r.process.poll() is not None for r in recordings):
                    evidence["profiler_ended_before_result"] = True
                    break
                time.sleep(0.1)
        elif bounded:
            sample_end = time.monotonic() + duration
            while (remaining := sample_end - time.monotonic()) > 0:
                if not proc_root.exists() or (run / "result.json").exists():
                    raise RuntimeError("owned game exited during bounded sampling")
                if any(r.process is not None and r.process.poll() is not None for r in recordings):
                    raise RuntimeError("profiler exited during bounded sampling")
                if args.no_causal_trigger and (trigger.exists() or trace.exists()):
                    raise RuntimeError("causal capture started during CPU-only sampling")
                time.sleep(min(0.1, remaining))
        else:
            time.sleep(duration)
        for recording in recordings:
            if recording.process.poll() is None:
                try:
                    recording.control("disable")
                except RuntimeError:
                    if not args.whole_run or recording.process.poll() != 0:
                        raise
                    evidence["profiler_exited_during_disable"] = recording.name
        evidence["sample_end_ns"] = time.monotonic_ns()
        if args.no_causal_trigger:
            if trigger.exists() or trace.exists():
                raise RuntimeError("causal capture started before CPU-only sampling closed")
            evidence.update(causal_inactive_at_end=True,
                            status="recorded; CPU-only sample window; no causal trigger")
        else:
            evidence["status"] = "recorded; actual sample/causal overlap awaits verification"
    except BaseException as error:
        evidence.update(status="failed", error=str(error))
        # A launched bench still owes its verdict; the runner is drained below.
        if runner is None or not isinstance(error, Exception):
            raise
        failure = error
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
                if runner is not None:
                    evidence["export_status"] = "waiting for owned runner completion"
                    save()
                    runner_returncode = runner.wait()
                    evidence.update(runner_returncode=runner_returncode,
                                    runner_wait_complete_ns=time.monotonic_ns())
                if runner is None and proc_root.exists():
                    # Direct attachment does not own the game's remaining
                    # lifetime. Keep exact raw inputs for a later offline export.
                    evidence.update(export_status="pending; direct-attach target still live",
                                    pending_exports=[str(r.data) for r in recordings
                                                     if r.data.exists()])
                    save()
                else:
                    evidence.update(export_status="exporting after target closure",
                                    export_begin_ns=time.monotonic_ns())
                    save()
                    try:
                        export_recordings(recordings, decoder)
                    except Exception as error:
                        evidence["export_error"] = str(error)
                    evidence.update(export_status="export attempted; inspect per-recording results",
                                    export_end_ns=time.monotonic_ns())
                    save()
    verdict_code = None
    if runner is not None:
        try:
            import zelda_report
            print("\n" + "=" * 72, flush=True)
            summary = zelda_report.summarize(run)
            if failure is not None:
                summary["warnings"].append(f"profiler: {failure}")
            print(zelda_report.write(run, summary), flush=True)
            verdict_code = zelda_report.exit_code(summary)
            base = zelda_report.baseline()
            if base is not None and base != run:
                print("\n--- against pinned baseline ---", flush=True)
                print(zelda_report.compare_text(zelda_report.summarize(base), summary)[0], flush=True)
            print("=" * 72, flush=True)
        except Exception as error:
            print(f"Benchmark summary unavailable: {type(error).__name__}: {error}", file=sys.stderr, flush=True)
    print(metadata, flush=True)
    if runner is not None:
        if verdict_code is None:
            verdict_code = 1 if failure is not None or runner_returncode else 0
        raise SystemExit(verdict_code)


if __name__ == "__main__":
    main()
