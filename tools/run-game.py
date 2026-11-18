#!/usr/bin/env python3
"""Run a real game session with bounded first-present evidence and optional GDB."""
import argparse
from contextlib import ExitStack
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time

from run_reports import destination, publish
from run_evidence import binary_identity, environment, finish, select_profile, validate_fault_source, verification
import run_capture
import run_resources
import run_window
from run_visual import VisualGate
from run_visual_observation import Observation
from diagnostics._amdgpu import Sampler as GpuTelemetry
from run_gpu_dpm import Comparison as GpuDpmComparison
from run_retention import prune

ROOT = Path(__file__).resolve().parents[1]


def descendant(pid, parent):
    try:
        while pid > 1:
            if pid == parent:
                return True
            fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            pid = int(fields[1])
    except (OSError, ValueError):
        pass
    return False


def game_pid(parent):
    result = subprocess.run(["pgrep", "-f", "^" + str(ROOT / "target/release/host") + " "],
                            capture_output=True, text=True)
    return next((int(p) for p in result.stdout.split() if descendant(int(p), parent)), None)


def memory_snapshot(pid):
    """Keep actual process/DRM allocations beside captures, not estimates from FPS."""
    root = Path(f"/proc/{pid}")
    try:
        status = dict(line.split(":", 1) for line in (root / "status").read_text().splitlines() if ":" in line)
        drm = {}
        for fd in (root / "fdinfo").iterdir():
            try:
                fields = dict(line.split(":", 1) for line in fd.read_text().splitlines() if line.startswith("drm-"))
            except FileNotFoundError:
                continue
            if "drm-client-id" in fields:
                identity = fields.get("drm-pdev", "") + ":" + fields["drm-client-id"]
                drm[identity] = {k: v.strip() for k, v in fields.items()}
        return dict(process={k: status[k].strip() for k in ("VmRSS", "VmHWM", "VmSwap", "Threads") if k in status}, drm=drm)
    except OSError as error:
        return dict(unavailable=str(error))


def button(path, down):
    # Existing game-local live input works independently of desktop focus.
    # Atomic replacement prevents a poll from observing a partially written line.
    pending = path.with_suffix(".pending")
    pending.write_text("A\n" if down else "\n")
    pending.replace(path)


def resident_vram_kib(snapshot):
    clients = snapshot.get("drm", {})
    values = [re.fullmatch(r"(\d+) KiB", fields.get("drm-resident-vram", ""))
              for fields in clients.values()]
    if not values or not all(values):
        return None
    return sum(int(value[1]) for value in values)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("performance", "load"))
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--cpu-limit", type=int, default=75, metavar="PERCENT",
                        help="aggregate workload CPU budget on each machine (1-75 percent; default: 75)")
    parser.add_argument("--host-bda-ledger", action="store_true",
                        help="retain a bounded host buffer-address ledger for GPU fault diagnosis")
    parser.add_argument("--gpu-memory-audit", action="store_true",
                        help="record allocation roles and memory-type selection for residency diagnosis; not timing acceptance")
    parser.add_argument("--expected-compiler-id", help="require this exact native compiler identity in the release executable before launch")
    parser.add_argument("--native-fault-source", metavar="SHA256",
                        help="retain fault scalars and pointer admission evidence for one exact native source; diagnostic, not timing acceptance")
    parser.add_argument("--gpu-telemetry-pci", help="read-only AMD telemetry for this PCI device over the first guest-present 60-second window")
    parser.add_argument("--gpu-telemetry-after", type=float, default=0,
                        help="delay the 60-second telemetry window after first guest present")
    parser.add_argument("--no-replay-phase-profile", action="store_true",
                        help="disable replay CPU phase spans and summaries; GPU operation samples and CPU statistics remain enabled")
    parser.add_argument("--gpu-operation-causal-profile", action="store_true",
                        help="capture up to 4096 draw/dispatch intervals while the bounded causal trace is active; diagnostic, not timing acceptance")
    parser.add_argument("--gpu-dpm-compare", action="store_true",
                        help="explicitly activate one auto/profile_peak stock DPM comparison; requires AMD telemetry, restores original auto on exit")
    parser.add_argument("--native-code", type=Path,
                        default=ROOT / "build/compiled-guest/oot-update.so",
                        help="compiled guest library passed to host; default: baseline oot-update.so")
    run_capture.arguments(parser)
    parser.add_argument("--report-to", action="append", type=destination, default=[],
                        metavar="SCOPE=TERMINAL", help="deliver one area-specific hc report after run exit (or build failure); repeat per owner")
    parser.add_argument("--checkpoint-to", type=destination, metavar="SCOPE=TERMINAL",
                        help="stage and 60-second reports to the integrating agent, not the workers")
    parser.add_argument("--memory-gib", type=int, help="optional tighter game RAM limit in GiB; aggregate run capped at 75 percent of physical RAM")
    parser.add_argument("--watch-address", type=lambda value: int(value, 0),
                        help="load mode: log hardware write-watchpoint hits at this guest address")
    parser.add_argument("--seconds", type=int, help="runtime budget from first guest present (default: performance 60, load 180)")
    parser.add_argument("--preparation-seconds", type=int, default=3600,
                        help="separate startup preparation ceiling (default 3600)")
    parser.add_argument("--observe-after-visual-failure-seconds", type=int, default=0,
                        help="diagnostic observation after the first visual failure, capped by the run budget (0-300 seconds; default: 0)")
    parser.add_argument("--input-delay", type=float, default=30,
                        help="seconds before pressing A, from pipeline readiness in load mode "
                             "or first guest present in performance mode (default 30)")
    parser.add_argument("--input-pulses", type=int,
                        help="bounded automatic A presses (3 for Continue, first save, Load); "
                             "performance mode does not send input unless requested")
    parser.add_argument("--interrupt-at", type=int,
                        help="load mode: interrupt the real game at this second for all-thread GDB stacks")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    parser.add_argument("--profile", type=Path, help="existing private game profile directory (default: build/profile-rust)")
    args = parser.parse_args()
    run_capture.validate(parser, args)
    if args.expected_compiler_id and not re.fullmatch("[0-9a-f]{64}", args.expected_compiler_id):
        parser.error("--expected-compiler-id must be a lowercase SHA256 identity")
    if args.native_fault_source and not re.fullmatch("[0-9a-f]{64}", args.native_fault_source):
        parser.error("--native-fault-source must be a lowercase SHA256 identity")
    if not 0 <= args.gpu_telemetry_after < 3600:
        parser.error("--gpu-telemetry-after must be finite and between 0 and 3600 seconds")
    if args.gpu_dpm_compare and not args.gpu_telemetry_pci:
        parser.error("--gpu-dpm-compare requires --gpu-telemetry-pci")
    seconds = args.seconds if args.seconds is not None else (60 if args.mode == "performance" else 180)
    if seconds < 1:
        parser.error("--seconds must be positive")
    if args.preparation_seconds < 1:
        parser.error("--preparation-seconds must be positive")
    if not 0 <= args.observe_after_visual_failure_seconds <= 300:
        parser.error("--observe-after-visual-failure-seconds must be between 0 and 300")
    if args.input_delay < 0:
        parser.error("--input-delay must be nonnegative")
    if args.input_pulses is not None and args.input_pulses < 1:
        parser.error("--input-pulses requires a positive count")
    if args.memory_gib is not None and args.memory_gib < 1:
        parser.error("--memory-gib must be positive")
    if args.watch_address is not None and (args.mode != "load" or args.watch_address <= 0):
        parser.error("--watch-address requires load mode and a positive address")
    if args.interrupt_at is not None and (args.mode != "load" or not 0 < args.interrupt_at <= seconds):
        parser.error("--interrupt-at requires load mode and 0 < time <= --seconds")
    try:
        profile = select_profile(ROOT, args.profile)
        scoped_status = run_resources.enter(args.cpu_limit)
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        parser.error(str(error))
    if scoped_status is not None:
        return scoped_status
    os.chdir(ROOT)
    native_code = args.native_code.resolve()
    if not native_code.is_file():
        parser.error(f"compiled guest library unavailable: {native_code}")
    with native_code.open("rb") as library:
        native_sha256 = hashlib.file_digest(library, "sha256").hexdigest()
    os.umask(0o077)
    if (args.report_to or args.checkpoint_to) and not shutil.which("hc"):
        parser.error("report delivery requires hc")
    if len(set(args.report_to)) != len(args.report_to):
        parser.error("--report-to contains a duplicate scope and destination")
    for tool in ("hyprctl", "grim", "pgrep", "systemd-run", *( ["gdb"] if args.mode == "load" else [])):
        if not shutil.which(tool):
            parser.error(f"required tool unavailable: {tool}")
    if args.native_fault_source:
        try:
            print(validate_fault_source(ROOT, profile, args.native_fault_source), flush=True)
        except ValueError as error:
            parser.error(str(error))
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/diagnostics" / (stamp + "-" + args.mode)
    try:
        capture = run_capture.prepare(args, os.environ, ROOT, out)
    except ValueError as error:
        parser.error(str(error))
    frame_trigger = capture.trigger if capture and capture.on_video else None
    out.mkdir(parents=True)
    run_resources.register_evidence(out)
    prune(out.parent)
    print(f"Run artifacts: {out}", flush=True)
    if capture:
        capture.announce()
    gate = VisualGate(out, frame_trigger=frame_trigger,
                      capture_path=str(capture.path) if capture else None)
    observation = Observation(args.observe_after_visual_failure_seconds)
    gate.checkpoint("runner-started", 0)
    try:
        env = environment(capture.inherited(os.environ) if capture else os.environ,
                          args.gpu_telemetry_after, capture is not None,
                          native_fault_source=args.native_fault_source,
                          gpu_memory_audit=args.gpu_memory_audit,
                          replay_phase_profile=not args.no_replay_phase_profile,
                          gpu_operation_causal_profile=args.gpu_operation_causal_profile)
        metadata_audit = run_capture.audit_environment(args, env, out)
    except ValueError as error:
        parser.error(str(error))
    causal_trigger = run_capture.causal_environment(args, env, out)
    causal_input_at = None
    env.pop("ZELDA_NATIVE_PREP_STREAM", None)
    env.pop("ZELDA_NATIVE_PREP_SERVER_SHARE", None)
    env.pop("ZELDA_HOST_BDA_LEDGER", None)
    if args.host_bda_ledger:
        env["ZELDA_HOST_BDA_LEDGER"] = str(out / "host-bda-ledger.txt")
    env["ZELDA_NATIVE_PREP_CPU_LIMIT"] = f"{args.cpu_limit:g}"
    manifest = dict(mode=args.mode, seconds=seconds, build_requested=args.build, profile=str(profile),
                    visual_failure_observation=observation.metadata(),
                    gpu_metadata_audit=metadata_audit,
                    instrumentation=dict(
                        gpu_memory_audit=env.get("ZELDA_GPU_MEMORY_AUDIT") == "1",
                        replay_phase_profile=env.get("ZELDA_REPLAY_PHASE_PROFILE") == "1",
                        gpu_operation_profile=env.get("ZELDA_GPU_OPERATION_PROFILE") == "1",
                        gpu_operation_causal_profile=env.get("ZELDA_GPU_OPERATION_PROFILE_CAUSAL") == "1",
                        cpu_stats=env.get("ZELDA_CPU_STATS") == "1",
                        frame_causal_armed="ZELDA_FRAME_CAUSAL_TRACE" in env),
                    shader_preparation=dict(policy="local", startup="desktop", live_cold="desktop"),
                    cpu_budget=run_resources.settings(args.cpu_limit),
                    revision=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    dirty=subprocess.check_output(["git", "status", "--short"], text=True),
                    native_code=dict(path=str(native_code), sha256=native_sha256),
                    flags={k: v for k, v in env.items() if k.startswith("ZELDA_")})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    live_input = out / "live-input.txt" if args.mode == "load" or args.input_pulses else None
    if live_input is not None:
        button(live_input, False)
        env["DKB_LIVE_INPUT"] = str(live_input)
    if args.build:
        build_env = env.copy()
        for name in ("C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"):
            build_env.pop(name, None)
        build_env.update(CARGO_PROFILE_RELEASE_DEBUG="2")
        build_start = time.monotonic()
        gate.checkpoint("build-started", 0)
        with (out / "build.log").open("x") as log:
            built = subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "-p", "host",
                                    "--bin", "host", "--bin", "prepare-shaders"],
                                   env=build_env, stdout=log, stderr=subprocess.STDOUT)
        (out / "build-result.json").write_text(json.dumps(dict(
            exit_code=built.returncode, elapsed_seconds=time.monotonic() - build_start)))
        if built.returncode:
            gate.checkpoint("build-failed", 0, exit_code=built.returncode)
            verification(out)
            publish(out, args.report_to, "build")
            print(f"Build failed; game not started; artifacts: {out}", flush=True)
            return built.returncode
        gate.checkpoint("build-complete", 0, duration=time.monotonic() - build_start)
    manifest["executable"] = binary_identity(ROOT / "target/release/host", args.expected_compiler_id)
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    if args.expected_compiler_id and not manifest["executable"]["compiler_id_verified"]:
        (out / "result.json").write_text(json.dumps(dict(
            status="identity-mismatch", outcome="expected compiler absent from release executable")))
        verification(out)
        publish(out, args.report_to, "build")
        print(f"Compiler identity mismatch; game not started; artifacts: {out}", flush=True)
        return 1
    command = [str(ROOT / "target/release/host"), str(args.game_root / "oot-update/exefs"),
               str(args.game_root / "oot-update/romfs"), str(args.game_root / "fsr411"),
               "--profile", str(profile) if args.profile is not None else "build/profile-rust",
               "--native-code", str(native_code)]
    for name in ("RESIDENT_TEXTURE_TRANSFER", "BATCH_CHECKPOINTS", "C_TEXTURE_FENCE_POLICY"):
        env["ZELDA_EXPERIMENT_" + name] = "1"
    env.pop("ZELDA_EXPERIMENT_UNGATED_CORES", None)
    # Runner deadlines separate archive preparation from the displayed workload.
    # A host wall-clock budget would expire during a legitimate cold compile.
    env.pop("ZELDA_RUN_LIMIT_MS", None)
    if args.mode == "load":
        # Batch GDB captures the live fault before the process/core can disappear.
        watch = []
        if args.watch_address is not None:
            watch_file = out / "watch.gdb"
            watch_file.write_text(
                "set language c\n"
                f"watch -location *(unsigned long long*){args.watch_address:#x}\n"
                "commands\nsilent\nprintf \"GUEST RECORD WRITE\\n\"\n"
                "info registers\nbt 16\ncontinue\nend\n")
            watch = ["source " + str(watch_file)]
        commands = ["set pagination off", "set confirm off", "set debuginfod enabled off",
                    "set print thread-events off", "handle SIGPIPE nostop noprint pass",
                    *watch,
                    "run " + shlex.join(command[1:]) + " >" + shlex.quote(str(out / "game.out")) +
                    " 2>" + shlex.quote(str(out / "game.err")),
                    "info registers", "x/24i $pc-32", "bt full", "thread apply all bt",
                    "info proc mappings"]
        command = ["gdb", "-q", "-batch", *sum((["-ex", c] for c in commands), []), command[0]]
    manifest.update(preparation_seconds=args.preparation_seconds,
                    frame_capture=capture.metadata() if capture else None,
                    visual_gate=dict(movie_fade_seconds=gate.grace, blank_seconds=gate.blank_seconds,
                                     startup_wall_seconds=gate.startup_seconds,
                                     frame_trigger=str(frame_trigger) if frame_trigger else None),
                    interrupt_at=args.interrupt_at,
                    input_delay=args.input_delay, input_pulses=args.input_pulses,
                    memory_gib=args.memory_gib, command=command,
                    native_code=dict(path=str(native_code), sha256=native_sha256),
                    live_input=str(live_input) if live_input is not None else None,
                    flags={k: v for k, v in env.items() if k.startswith("ZELDA_")})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    scoped = ["systemd-run", "--user", "--scope", "--slice=" + run_resources.current_slice()]
    if args.memory_gib is not None:
        scoped += ["-p", f"MemoryMax={args.memory_gib}G", "-p", "MemorySwapMax=0"]
    scoped += command
    with ExitStack() as cleanup, (out / ("gdb.txt" if args.mode == "load" else "game.out")).open("x") as stdout, \
         (out / ("runner.err" if args.mode == "load" else "game.err")).open("x") as stderr, (out / "input.log").open("x") as inputs:
        gate.checkpoint("shader-placement-local", 0, startup="desktop", live_cold="desktop")
        print("Shader compilation: desktop startup and live cold misses; server preparation is offline only", flush=True)
        gpu_telemetry = GpuTelemetry(out, args.gpu_telemetry_pci, args.gpu_telemetry_after) if args.gpu_telemetry_pci else None
        gpu_dpm = cleanup.enter_context(GpuDpmComparison(gpu_telemetry)) if args.gpu_dpm_compare else None
        proc = subprocess.Popen(scoped, env=env, stdout=stdout,
                                stderr=subprocess.STDOUT if args.mode == "load" else stderr,
                                start_new_session=True)
        start = time.monotonic()
        pid, held = None, False
        presses = 0
        next_press = 0.0
        captures = set()
        previous_memory = None
        timed_out = False
        interrupted = False
        budget_stopped = False
        checkpoint_reported = False
        preparation_reported = False
        scene_reported = False
        ready_at = None
        reported_events = len(gate.events)
        try:
            while proc.poll() is None:
                elapsed = time.monotonic() - start
                pid = pid or game_pid(proc.pid)
                previous_ready = ready_at
                gate.observe_log(elapsed)
                if gpu_telemetry:
                    gpu_telemetry.observe(elapsed, gate.present_at)
                if gpu_dpm:
                    gpu_dpm.observe()
                ready_at = gate.ready_at
                if args.mode == "load" and previous_ready is None and ready_at is not None:
                    inputs.write(f"{elapsed:.3f}s: ready; automatic input starts after {args.input_delay:g}s of readiness\n")
                    inputs.flush()
                budget = (args.preparation_seconds if gate.present_at is None
                          else gate.present_at + seconds)
                deadline = observation.deadline(gate, elapsed, budget)
                observing_failure = bool(gate.failure and observation.seconds and elapsed < deadline)
                if elapsed > deadline + 30:
                    timed_out = True
                    break
                if (args.mode == "performance" or (gate.failure and observation.seconds)) and elapsed >= deadline:
                    budget_stopped = gate.present_at is not None and not gate.failure
                    timed_out = not budget_stopped and not gate.failure
                    break
                input_start = ready_at if args.mode == "load" else gate.present_at
                input_active = ((not gate.failure or observing_failure) and input_start is not None
                                and elapsed >= input_start + args.input_delay
                                and (held or elapsed >= next_press)
                                and (args.mode == "load" or gate.visible_source_at is not None))
                input_active = input_active and (args.input_pulses is None or
                                                 presses < args.input_pulses or held)
                # The host's runtime deadline can itself be stuck behind the
                # replay lock. Stop the inferior, not the debugger/process group,
                # so the existing GDB post-run commands capture the real stall.
                interrupt_at = args.interrupt_at if args.interrupt_at is not None else deadline + 5
                if not interrupted and pid and ((gate.failure and not observing_failure) or
                                                (args.mode == "load" and elapsed >= interrupt_at)):
                    try:
                        os.kill(pid, signal.SIGINT)
                    except ProcessLookupError:
                        pass
                    else:
                        interrupted = True
                        (out / "interrupt.json").write_text(json.dumps(
                            dict(elapsed=elapsed, pid=pid, reason=gate.failure["reason"] if gate.failure else "requested stack capture" if args.interrupt_at is not None else
                                 "preparation ceiling reached" if ready_at is None else "gameplay runtime budget reached"), indent=2))
                        print(f"{elapsed:.0f}s: interrupted game for actual all-thread GDB stall capture", flush=True)
                if live_input is not None and input_active:
                    if causal_input_at is None:
                        causal_input_at = elapsed
                    gate.checkpoint("menu-gameplay-input-started", elapsed,
                                    meaning="A input only; menu and gameplay not verified")
                    held = not held
                    button(live_input, held)
                    edge = time.monotonic_ns()
                    if held:
                        presses += 1
                    elif args.mode == "performance":
                        next_press = elapsed + 0.8
                    inputs.write(json.dumps(dict(monotonic_ns=edge, host_pid=pid,
                                                 press=presses, buttons="A" if held else "")) + "\n")
                    inputs.flush()
                    if not held and args.input_pulses is not None and presses >= args.input_pulses:
                        gate.checkpoint("automatic-input-complete", elapsed, presses=presses,
                                        meaning="input released; scene awaits inspection, not verified gameplay")
                elif live_input is not None and held:
                    held = False
                    button(live_input, False)
                gate.observe_input(live_input, elapsed)
                if causal_trigger is not None and causal_input_at is not None and elapsed >= causal_input_at + args.frame_causal_on_input:
                    causal_trigger.touch(exist_ok=False)
                    gate.checkpoint("frame-causal-triggered", elapsed, trigger=str(causal_trigger))
                    causal_trigger = None
                w, window_source = run_window.owned_window(pid) if pid else (None, None)
                if w:
                    interval = 2 if gate.present_at is not None else 10
                    marks = (int(elapsed // interval) * interval,)
                    for mark in marks:
                        if mark > 0 and elapsed >= mark and mark not in captures:
                            captures.add(mark)
                            path = out / f"window-{mark}.png"
                            compositor = run_window.observe(w, window_source)
                            capture_source = dict(started=run_window.timestamp())
                            try:
                                captured = subprocess.run(["grim", "-T", str(w["stableId"]), str(path)],
                                                          stdout=subprocess.DEVNULL, stderr=stderr, timeout=4)
                                capture_source.update(finished=run_window.timestamp(), exit_code=captured.returncode)
                                if captured.returncode == 0:
                                    gate.inspect(path, elapsed)
                            except subprocess.TimeoutExpired:
                                capture_source.update(finished=run_window.timestamp(), failure="capture-timeout")
                                gate.fail(elapsed, "game-window capture timed out")
                            memory = memory_snapshot(pid)
                            (out / f"window-{mark}.json").write_text(json.dumps(
                                dict(elapsed=elapsed, window=w, memory=memory,
                                     compositor=compositor, capture_source=capture_source,
                                     scope="exact game only"), indent=2))
                            resident = resident_vram_kib(memory)
                            if previous_memory is not None and resident is not None:
                                before_at, before = previous_memory
                                delta = resident - before
                                if abs(delta) >= 512 * 1024 and abs(delta) >= before * 0.25:
                                    event = dict(elapsed=elapsed, previous_elapsed=before_at,
                                                 resident_vram_kib=resident, previous_vram_kib=before,
                                                 delta_kib=delta, process=memory.get("process", {}))
                                    with (out / "residency-events.jsonl").open("a") as events:
                                        events.write(json.dumps(event) + "\n")
                                    print(f"{elapsed:.0f}s: VRAM residency {before / 1048576:.2f} -> "
                                          f"{resident / 1048576:.2f} GiB; RSS "
                                          f"{memory.get('process', {}).get('VmRSS', 'unavailable')} "
                                          "(allocation change, not GPU utilisation)", flush=True)
                            previous_memory = (elapsed, resident) if resident is not None else None
                gate.deadline(elapsed)
                observation.deadline(gate, elapsed, budget)
                if len(gate.events) > reported_events:
                    reported_events = len(gate.events)
                    if args.checkpoint_to and (gate.failure or
                            "video-nonblank-observed" in gate.seen and not scene_reported):
                        publish(out, [args.checkpoint_to], "checkpoint")
                        scene_reported = True
                if gate.present_at is None and elapsed >= 60 and not preparation_reported:
                    preparation_reported = True
                    gate.checkpoint("preparation-progress-check", elapsed,
                                    meaning="inspect preparation progress and resources; no guest frame yet")
                    if args.checkpoint_to:
                        publish(out, [args.checkpoint_to], "checkpoint")
                if gate.present_at is not None and elapsed - gate.present_at >= 60 and not checkpoint_reported:
                    checkpoint_reported = True
                    if args.checkpoint_to:
                        publish(out, [args.checkpoint_to], "checkpoint")
                time.sleep(0.4)
        finally:
            if gpu_telemetry:
                gpu_telemetry.finish()
            if live_input is not None:
                button(live_input, False)
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
        (out / "exit.txt").write_text(str(proc.returncode) + "\n")
    result, exit_code = finish(out, gate, args.mode, proc.returncode, timed_out,
                               interrupted, budget_stopped)
    publish(out, args.report_to, "exit")
    print(f"{result['outcome']}; runner exit {proc.returncode}; artifacts: {out}")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
