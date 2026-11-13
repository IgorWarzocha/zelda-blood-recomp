#!/usr/bin/env python3
"""Real-game runner: --build, performance (60s), or load (spam A under GDB)."""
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
from run_visual import VisualGate
from diagnostics._amdgpu import Sampler as GpuTelemetry
from run_gpu_dpm import Comparison as GpuDpmComparison

ROOT = Path(__file__).resolve().parents[1]


def window(pid):
    result = subprocess.run(["hyprctl", "-j", "clients"], capture_output=True, text=True)
    if result.returncode:
        return None
    matches = [w for w in json.loads(result.stdout)
               if w["class"] == "zelda-rust-recomp" and w["pid"] == pid and w["mapped"]]
    return matches[0] if len(matches) == 1 else None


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
    parser.add_argument("--gpu-telemetry-pci", help="read-only AMD telemetry for this PCI device over the first guest-present 60-second window")
    parser.add_argument("--gpu-telemetry-after", type=float, default=0,
                        help="delay the 60-second telemetry window after first guest present")
    parser.add_argument("--gpu-dpm-compare", action="store_true",
                        help="explicitly activate one auto/profile_peak stock DPM comparison; requires AMD telemetry, restores original auto on exit")
    parser.add_argument("--native-code", type=Path,
                        default=ROOT / "build/compiled-guest/oot-update.so",
                        help="compiled guest library passed to host; default: baseline oot-update.so")
    parser.add_argument("--frame-trigger-on-video", action="store_true",
                        help="create ZELDA_FRAME_DUMP_TRIGGER after actual nonblank picture delivery")
    parser.add_argument("--report-to", action="append", type=destination, default=[],
                        metavar="SCOPE=TERMINAL", help="deliver one area-specific hc report after run exit (or build failure); repeat per owner")
    parser.add_argument("--checkpoint-to", type=destination, metavar="SCOPE=TERMINAL",
                        help="stage and 60-second reports to the integrating agent, not the workers")
    parser.add_argument("--memory-gib", type=int, help="optional scope RAM limit in GiB; default unrestricted")
    parser.add_argument("--watch-address", type=lambda value: int(value, 0),
                        help="load mode: log hardware write-watchpoint hits at this guest address")
    parser.add_argument("--seconds", type=int, help="runtime budget; load starts at pipeline READY (default: performance 60, load 180)")
    parser.add_argument("--preparation-seconds", type=int, default=3600,
                        help="load mode: separate startup preparation ceiling (default 3600)")
    parser.add_argument("--input-delay", type=float, default=30,
                        help="load mode: seconds after pipeline readiness before pressing A (default 30)")
    parser.add_argument("--input-pulses", type=int,
                        help="stop automatic A input after this many presses; leave the scene for inspection")
    parser.add_argument("--interrupt-at", type=int,
                        help="load mode: interrupt the real game at this second for all-thread GDB stacks")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    args = parser.parse_args()
    if not 0 <= args.gpu_telemetry_after < 3600:
        parser.error("--gpu-telemetry-after must be finite and between 0 and 3600 seconds")
    if args.gpu_dpm_compare and not args.gpu_telemetry_pci:
        parser.error("--gpu-dpm-compare requires --gpu-telemetry-pci")
    frame_trigger = None
    if args.frame_trigger_on_video:
        trigger = os.environ.get("ZELDA_FRAME_DUMP_TRIGGER")
        if not trigger:
            parser.error("--frame-trigger-on-video requires ZELDA_FRAME_DUMP_TRIGGER")
        frame_trigger = Path(trigger)
        if not frame_trigger.is_absolute():
            frame_trigger = ROOT / frame_trigger
        if frame_trigger.exists():
            parser.error("frame trigger must be a fresh nonexistent path")
    seconds = args.seconds if args.seconds is not None else (60 if args.mode == "performance" else 180)
    if seconds < 1:
        parser.error("--seconds must be positive")
    if args.preparation_seconds < 1:
        parser.error("--preparation-seconds must be positive")
    if args.input_delay < 0:
        parser.error("--input-delay must be nonnegative")
    if args.input_pulses is not None and (args.mode != "load" or args.input_pulses < 1):
        parser.error("--input-pulses requires load mode and a positive count")
    if args.memory_gib is not None and args.memory_gib < 1:
        parser.error("--memory-gib must be positive")
    if args.watch_address is not None and (args.mode != "load" or args.watch_address <= 0):
        parser.error("--watch-address requires load mode and a positive address")
    if args.interrupt_at is not None and (args.mode != "load" or not 0 < args.interrupt_at <= seconds):
        parser.error("--interrupt-at requires load mode and 0 < time <= --seconds")
    os.chdir(ROOT)
    native_code = args.native_code.resolve()
    if not native_code.is_file():
        parser.error(f"compiled guest library unavailable: {native_code}")
    with native_code.open("rb") as library:
        native_sha256 = hashlib.file_digest(library, "sha256").hexdigest()
    os.umask(0o077)
    if (args.report_to or args.checkpoint_to) and not shutil.which("hc"):
        parser.error("report delivery requires hc")
    if len({role for role, _ in args.report_to}) != len(args.report_to):
        parser.error("--report-to accepts one destination per scope")
    for tool in ("hyprctl", "grim", "pgrep", "systemd-run", *( ["gdb"] if args.mode == "load" else [])):
        if not shutil.which(tool):
            parser.error(f"required tool unavailable: {tool}")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/diagnostics" / (stamp + "-" + args.mode)
    out.mkdir(parents=True)
    print(f"Run artifacts: {out}", flush=True)
    gate = VisualGate(out, frame_trigger=frame_trigger)
    gate.checkpoint("runner-started", 0)
    env = os.environ.copy()
    live_input = out / "live-input.txt" if args.mode == "load" else None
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
            built = subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "-p", "host"],
                                   env=build_env, stdout=log, stderr=subprocess.STDOUT)
        (out / "build-result.json").write_text(json.dumps(dict(
            exit_code=built.returncode, elapsed_seconds=time.monotonic() - build_start)))
        if built.returncode:
            gate.checkpoint("build-failed", 0, exit_code=built.returncode)
            publish(out, args.report_to, "build")
            print(f"Build failed; game not started; artifacts: {out}", flush=True)
            return built.returncode
        gate.checkpoint("build-complete", 0, duration=time.monotonic() - build_start)
    command = [str(ROOT / "target/release/host"), str(args.game_root / "oot-update/exefs"),
               str(args.game_root / "oot-update/romfs"), str(args.game_root / "fsr411"),
               "--translator", "build/xlate/totk_xlate", "--profile", "build/profile-rust",
               "--native-code", str(native_code)]
    for name in ("RESIDENT_TEXTURE_TRANSFER", "BATCH_CHECKPOINTS", "C_TEXTURE_FENCE_POLICY"):
        env["ZELDA_EXPERIMENT_" + name] = "1"
    env.pop("ZELDA_EXPERIMENT_UNGATED_CORES", None)
    # Load-mode deadlines are owned here: archive preparation is not gameplay.
    # A host wall-clock budget would expire during a legitimate cold compile.
    env.pop("ZELDA_RUN_LIMIT_MS", None)
    if args.gpu_dpm_compare:
        env.update(ZELDA_GPU_OPERATION_PROFILE="1", ZELDA_GPU_OPERATION_PROFILE_AFTER_PRESENT="1",
                   ZELDA_GPU_OPERATION_PROFILE_AFTER_MS=str(int(args.gpu_telemetry_after * 1000)),
                   ZELDA_GPU_OPERATION_PROFILE_DURATION_MS="60000")
    if args.mode == "performance":
        env["ZELDA_RUN_LIMIT_MS"] = str(seconds * 1000)
        env.update(ZELDA_GPU_OPERATION_PROFILE="1", ZELDA_GPU_MEMORY_AUDIT="1",
                   ZELDA_VIDEO_AUDIT_PATH=str(out / "video.txt"),
                   ZELDA_VIDEO_AUDIT_AFTER_MS=str(max(0, seconds - 20) * 1000))
    else:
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
                    'printf "HOST_GUEST_FP_REGISTERS\\n"',
                    "thread apply all info registers mxcsr fctrl fstat",
                    "info proc mappings", "set language c", "x/128gx $rbx",
                    "set $g28=*(unsigned long long*)($rbx+0xe0)",
                    "set $g29=*(unsigned long long*)($rbx+0xe8)",
                    "x/64gx $g28-0x100", "x/64gx $g29-0x100",
                    "dump binary memory " + str(out / "cpu-candidate.bin") + " $rbx $rbx+1024",
                    "dump binary memory " + str(out / "x28-candidate.bin") + " $g28-4096 $g28+4096",
                    "dump binary memory " + str(out / "x29-candidate.bin") + " $g29-4096 $g29+4096",
                    "set $object24=*(unsigned long long*)($g29-24)",
                    "set $object8=*(unsigned long long*)($g29-8)",
                    "x/128gx $object24", "x/128gx $object8",
                    "dump binary memory " + str(out / "object24-candidate.bin") + " $object24 $object24+1024",
                    "dump binary memory " + str(out / "object8-candidate.bin") + " $object8 $object8+1024"]
        # Raw RBX/guest candidates are evidence only, not an assumption about a new fault's ABI.
        command = ["gdb", "-q", "-batch", *sum((["-ex", c] for c in commands), []), command[0]]
    manifest = dict(mode=args.mode, seconds=seconds, preparation_seconds=args.preparation_seconds,
                    visual_gate=dict(movie_fade_seconds=gate.grace, blank_seconds=gate.blank_seconds,
                                     startup_wall_seconds=gate.startup_seconds,
                                     frame_trigger=str(frame_trigger) if frame_trigger else None),
                    interrupt_at=args.interrupt_at,
                    input_delay=args.input_delay, input_pulses=args.input_pulses,
                    memory_gib=args.memory_gib, command=command,
                    native_code=dict(path=str(native_code), sha256=native_sha256),
                    live_input=str(live_input) if live_input is not None else None,
                    revision=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    dirty=subprocess.check_output(["git", "status", "--short"], text=True),
                    flags={k: v for k, v in env.items() if k.startswith("ZELDA_")})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    scoped = ["systemd-run", "--user", "--scope"]
    if args.memory_gib is not None:
        scoped += ["-p", f"MemoryMax={args.memory_gib}G", "-p", "MemorySwapMax=0"]
    scoped += command
    with ExitStack() as cleanup, (out / ("gdb.txt" if args.mode == "load" else "game.out")).open("x") as stdout, \
         (out / ("runner.err" if args.mode == "load" else "game.err")).open("x") as stderr, (out / "input.log").open("x") as inputs:
        gpu_telemetry = GpuTelemetry(out, args.gpu_telemetry_pci, args.gpu_telemetry_after) if args.gpu_telemetry_pci else None
        gpu_dpm = cleanup.enter_context(GpuDpmComparison(gpu_telemetry)) if args.gpu_dpm_compare else None
        proc = subprocess.Popen(scoped, env=env, stdout=stdout,
                                stderr=subprocess.STDOUT if args.mode == "load" else stderr,
                                start_new_session=True)
        start = time.monotonic()
        pid, held = None, False
        presses = 0
        captures = set()
        previous_memory = None
        timed_out = False
        interrupted = False
        checkpoint_reported = False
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
                if previous_ready is None and ready_at is not None:
                    inputs.write(f"{elapsed:.3f}s: ready; input starts after {args.input_delay:g}s of video\n")
                    inputs.flush()
                deadline = (seconds if args.mode == "performance" else
                            args.preparation_seconds if ready_at is None else ready_at + seconds)
                if gate.failure:
                    deadline = min(deadline, gate.failure["elapsed"])
                if elapsed > deadline + 30:
                    timed_out = True
                    break
                input_active = not gate.failure and ready_at is not None and elapsed >= ready_at + args.input_delay
                input_active = input_active and (args.input_pulses is None or
                                                 presses < args.input_pulses or held)
                # The host's runtime deadline can itself be stuck behind the
                # replay lock. Stop the inferior, not the debugger/process group,
                # so the existing GDB post-run commands capture the real stall.
                interrupt_at = args.interrupt_at if args.interrupt_at is not None else deadline + 5
                if not interrupted and pid and (gate.failure or (args.mode == "load" and elapsed >= interrupt_at)):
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
                    gate.checkpoint("menu-gameplay-input-started", elapsed,
                                    meaning="A input only; menu and gameplay not verified")
                    held = not held
                    button(live_input, held)
                    if held:
                        presses += 1
                    elif args.input_pulses is not None and presses >= args.input_pulses:
                        gate.checkpoint("automatic-input-complete", elapsed, presses=presses,
                                        meaning="input released; scene awaits inspection, not verified gameplay")
                elif live_input is not None and held:
                    held = False
                    button(live_input, False)
                w = window(pid) if pid else None
                if w:
                    interval = 2 if gate.present_at is not None else 10
                    marks = (int(elapsed // interval) * interval,)
                    for mark in marks:
                        if mark > 0 and elapsed >= mark and mark not in captures:
                            captures.add(mark)
                            path = out / f"window-{mark}.png"
                            try:
                                captured = subprocess.run(["grim", "-T", str(w["stableId"]), str(path)],
                                                          stdout=subprocess.DEVNULL, stderr=stderr, timeout=4)
                                if captured.returncode == 0:
                                    gate.inspect(path, elapsed)
                            except subprocess.TimeoutExpired:
                                gate.fail(elapsed, "game-window capture timed out")
                            memory = memory_snapshot(pid)
                            (out / f"window-{mark}.json").write_text(json.dumps(
                                dict(elapsed=elapsed, window=w, memory=memory,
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
                            print(f"{elapsed:.0f}s: captured game window; " +
                                  (("pressing A" if input_active else "automatic input inactive")
                                   if args.mode == "load" else "measuring movie cadence"), flush=True)
                gate.deadline(elapsed)
                if len(gate.events) > reported_events:
                    reported_events = len(gate.events)
                    if args.checkpoint_to:
                        publish(out, [args.checkpoint_to], "checkpoint")
                if elapsed >= 60 and not checkpoint_reported:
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
    video = out / "video.txt"
    if video.exists():
        samples = [tuple(map(int, m)) for m in re.findall(
            r"t_us=(\d+) operation=read_nv12_two_plane_copy .*? sequence=(\d+)", video.read_text())]
        if len(samples) > 1 and samples[-1][0] > samples[0][0]:
            fps = (samples[-1][1] - samples[0][1]) * 1e6 / (samples[-1][0] - samples[0][0])
            print(f"Sustained movie cadence: {fps:.3f} frames/s (NOT gameplay FPS)")
    debugger = (out / "gdb.txt").read_text() if args.mode == "load" else ""
    fault = re.search(r'received signal (SIG\w+)', debugger)
    incomplete = args.mode == "load" and not fault and not re.search(r"\[Inferior .* exited", debugger)
    outcome = ("visual gate failed: " + gate.failure["reason"] if gate.failure else
               "runner exceeded game limit plus 30s allowance" if timed_out else
               "interrupted real-game stack capture; gameplay acceptance not established" if interrupted and fault and fault[1] == "SIGINT" else
               "crash: " + fault[1] if fault else
               "incomplete debugger capture; inspect scope journal for termination/OOM" if incomplete else
               "run ended; gameplay acceptance not established")
    (out / "result.json").write_text(json.dumps(dict(
        runner_exit=proc.returncode, outcome=outcome, gameplay_verified=False), indent=2))
    publish(out, args.report_to, "exit")
    print(f"{outcome}; runner exit {proc.returncode}; artifacts: {out}")
    return 1 if gate.failure or timed_out or fault or incomplete else (0 if proc.returncode in (0, 124) else proc.returncode)


if __name__ == "__main__":
    sys.exit(main())
