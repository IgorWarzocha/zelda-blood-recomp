#!/usr/bin/env python3
"""Run a real game session with bounded first-present evidence and optional GDB."""
import argparse
from contextlib import ExitStack
import datetime
import json
import math
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time

from run_reports import destination, publish
from run_evidence import (
    binary_identity, environment, finish, finish_slice_capture, native_code_identity,
    prepare_slice_capture, select_profile, verification,
)
import run_capture
import run_gamescope
import run_host_build
import run_prewarm
import run_resources
from run_input_route import CameraPan, InputRoute, ShopLoop, button
from run_video_capture import VideoCapture
from run_window_capture import WindowCapture
from run_owned_process import HostProcess, identity, stop_launch
from run_visual import Observation, VisualGate
from run_retention import prune
from observed_shader_selection import update_roster

ROOT = Path(__file__).resolve().parents[1]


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


def gpu_clocks(clients):
    """Spot clocks from the same AMD GPU as the host's DRM counters."""
    devices = {f.get("drm-pdev", "").strip() for f in clients.values()}
    if len(devices) != 1 or any(f.get("drm-driver", "").strip() != "amdgpu" for f in clients.values()):
        return {}
    device = devices.pop()
    if not re.fullmatch(r"[\da-f]{4}:[\da-f]{2}:[\da-f]{2}\.\d", device):
        return {}
    clocks = {}
    for label in Path(f"/sys/bus/pci/devices/{device}/hwmon").glob("hwmon*/freq*_label"):
        try:
            name = label.read_text().strip()
            if name in ("mclk", "sclk"):
                hz = int(label.with_name(label.name.replace("_label", "_input")).read_text())
                clocks[name + "_mhz"] = hz / 1e6
        except (OSError, ValueError):
            continue
    return clocks


def drm_kib(clients, key):
    # DRM fdinfo can switch units between samples for exact multiples.
    result = 0
    for fields in clients.values():
        value = fields.get(key, "0").strip()
        if value == "0":
            continue
        match = re.fullmatch(r"(\d+) (KiB|MiB|GiB|B)", value)
        if not match:
            raise ValueError(f"unexpected {key}: {value!r}")
        result += int(match[1]) * {"B": 1, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3}[match[2]]
    return result // 1024


def gpu_sample(pid):
    """Engine busy time and residency summed over this process's DRM clients."""
    root = Path(f"/proc/{pid}")
    clients = {}
    try:
        for fd in (root / "fdinfo").iterdir():
            try:
                text = fd.read_text()
            except OSError:
                continue
            if "drm-client-id" not in text:
                continue
            fields = dict(line.split(":", 1) for line in text.splitlines() if line.startswith("drm-"))
            clients[fields.get("drm-pdev", "").strip() + fields["drm-client-id"].strip()] = fields
        status = (root / "status").read_text()
    except OSError:
        return None

    def total(name):
        if not name.startswith("drm-engine-"):
            return drm_kib(clients, name)
        return sum(int(f.get(name, "0").split()[0] or 0) for f in clients.values())
    hwm = re.search(r"VmHWM:\s+(\d+)", status)
    rss = re.search(r"VmRSS:\s+(\d+)", status)
    return dict(gfx_ns=total("drm-engine-gfx"), compute_ns=total("drm-engine-compute"),
                vram_kib=total("drm-memory-vram"), gtt_kib=total("drm-memory-gtt"),
                resident_vram_kib=total("drm-resident-vram"), resident_gtt_kib=total("drm-resident-gtt"),
                total_vram_kib=total("drm-total-vram"), total_gtt_kib=total("drm-total-gtt"),
                rss_kib=int(rss[1]) if rss else 0, hwm_kib=int(hwm[1]) if hwm else 0,
                **gpu_clocks(clients))


def resident_vram_kib(snapshot):
    clients = snapshot.get("drm", {})
    return drm_kib(clients, "drm-resident-vram") if clients else None


def host_arguments(args, executable, profile, native_code):
    game = args.game_root / "oot-update"
    if args.blood:
        return [str(executable), str(native_code), str(game / "exefs"), str(game / "romfs"), str(profile)]
    return [str(executable), str(game / "exefs"), str(game / "romfs"), str(args.game_root / "fsr-sdk"),
            "--profile", str(profile) if args.profile is not None else "build/profile-rust",
            "--native-code", str(native_code)]


def build_host(args, executable, out, env, jobs):
    if args.blood:
        return run_host_build.build_blood(out, env, executable)
    return run_host_build.build(out, env, jobs)


def prepare_shaders(args, executable, profile, env, out):
    if args.blood:
        # The Blood host prepares its shaders itself, in its own window.
        return dict(status="in-game", reused=None, host=dict(compiler="blood"))
    return run_prewarm.ensure_ready(executable=executable, profile=profile, game_root=args.game_root,
                                    env=env, evidence_dir=out, lock_dir=out)


def run_play(args, host_executable, profile, native_code, native_identity):
    """Launch an unlimited interactive desktop session with zero-knob defaults.

    Always builds if missing (or `--build`), sets `radv_cooperative_matrix2_nv=true`,
    and unconditionally ensures full archive + retained prewarm is current.
    Without `--log`, stdout/stderr go to `/dev/null` for zero logging overhead.
    With `--log`, captures continuous `game.out`/`game.err` + memory audit with no cutoff.
    """
    env = environment(os.environ, gpu_memory_audit=args.log)
    env.setdefault("radv_cooperative_matrix2_nv", "true")
    env.pop("ZELDA_RUN_LIMIT_MS", None)

    out = None
    if args.log:
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
        out = ROOT / "build/diagnostics" / f"{stamp}-play"
        out.mkdir(parents=True)
        run_resources.register_evidence(out)
        prune(out.parent, active=out)
        env["ZELDA_FRAME_CAUSAL_TRACE"] = str(out / "frame-causal.tsv")
        env["ZELDA_FRAME_CAUSAL_TRIGGER"] = str(out / "frame-causal-now")
        print(f"Play logs: {out}", flush=True)

    need_build = args.build or (args.host_executable is None and not host_executable.is_file())
    if need_build:
        budget = run_resources.settings(args.cpu_limit)
        jobs = max(1, int(budget["available_cpus"] * min(args.cpu_limit, 75) / 100))
        build_out = out
        if build_out is None:
            stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
            build_out = ROOT / "build/diagnostics" / f"{stamp}-play-build"
            build_out.mkdir(parents=True)
        print(f"Building {host_executable.name}...", flush=True)
        build_code = build_host(args, host_executable, build_out, env, jobs)
        if build_code:
            print(f"Build failed (exit {build_code}); game not started; build log: {build_out}", flush=True)
            return build_code

    executable_info = binary_identity(host_executable, args.expected_compiler_id, env)
    if args.expected_compiler_id and not executable_info["compiler_id_verified"]:
        print("Compiler identity mismatch; game not started.", file=sys.stderr, flush=True)
        return 1

    try:
        prewarm_result = prepare_shaders(args, host_executable, profile, env, out)
    except (OSError, RuntimeError, ValueError) as error:
        print(f"Prewarm failed; game not started: {error}", file=sys.stderr, flush=True)
        return 1

    compiler_id = prewarm_result["host"]["compiler"]
    command = host_arguments(args, host_executable, profile, native_code)
    if args.visible_gamescope:
        if out is None:
            stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
            out = ROOT / "build/diagnostics" / f"{stamp}-play"
            out.mkdir(parents=True)
            run_resources.register_evidence(out)
        command = run_gamescope.wrap(command, env, out, visible=True, debugger=False)

    scoped = ["systemd-run", "--user", "--scope", "--slice=" + run_resources.current_slice()]
    if args.memory_gib is not None:
        scoped += ["-p", f"MemoryMax={args.memory_gib}G", "-p", "MemorySwapMax=0"]
    scoped += command

    if out is not None and args.log:
        manifest = dict(
            mode="play",
            unlimited=True,
            profile=str(profile),
            display="gamescope-sdl" if args.visible_gamescope else "desktop",
            executable=executable_info,
            compiler_id=compiler_id,
            native_code=native_identity,
            prewarm=dict(status=prewarm_result["status"], reused=prewarm_result["reused"]),
            radv_cooperative_matrix2_nv=env["radv_cooperative_matrix2_nv"],
            revision=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            dirty=subprocess.check_output(["git", "status", "--short"], text=True),
            command=command,
            flags={k: v for k, v in env.items() if k.startswith("ZELDA_")},
        )
        (out / "run.json").write_text(json.dumps(manifest, indent=2))

    print(
        f"Launching Zelda (play): host={host_executable.name} compiler={compiler_id[:12]} "
        f"guest={native_code.name} radv_coop_mat2={env['radv_cooperative_matrix2_nv']} "
        f"logging={'on -> ' + str(out) if args.log else 'off (zero overhead)'}",
        flush=True,
    )

    proc = None
    stopping = False
    old_handlers = {}

    def forward_stop(signum, _frame):
        nonlocal stopping
        if stopping or proc is None or proc.poll() is not None:
            return
        stopping = True
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass

    for signum in (signal.SIGINT, signal.SIGTERM):
        old_handlers[signum] = signal.signal(signum, forward_stop)

    try:
        with ExitStack() as stack:
            if args.log and out is not None:
                stdout_dest = stack.enter_context((out / "game.out").open("wb"))
                stderr_dest = stack.enter_context((out / "game.err").open("wb"))
            else:
                stdout_dest = subprocess.DEVNULL
                stderr_dest = subprocess.DEVNULL
            proc = subprocess.Popen(
                scoped,
                env=env,
                stdout=stdout_dest,
                stderr=stderr_dest,
                start_new_session=True,
            )
            returncode = proc.wait()
    finally:
        for signum, handler in old_handlers.items():
            signal.signal(signum, handler)

    if args.log and out is not None:
        (out / "exit.txt").write_text(f"{returncode}\n")
        print(f"Play session ended (exit {returncode}); logs: {out}", flush=True)
    else:
        print(f"Play session ended (exit {returncode}).", flush=True)
    return 0 if returncode in (0, -15, 143) else returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("performance", "load", "play"))
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--blood", action="store_true",
                        help="run the Blood host (build/blood/zelda), by default in build/profile-blood")
    parser.add_argument("--log", action="store_true",
                        help="play mode: record continuous game.out/game.err + GPU memory audit to build/diagnostics/")
    parser.add_argument("--host-executable", type=Path,
                        help="run an exact retained host executable instead of the workspace release binary")
    display = parser.add_mutually_exclusive_group()
    display.add_argument("--private-display", action="store_true",
                        help="profile on a private 1080p75 Gamescope Vulkan display, without physical scanout")
    display.add_argument("--visible-gamescope", action="store_true",
                         help="use a 1080p75 Gamescope window on Hyprland workspace 5")
    parser.add_argument("--cpu-limit", type=int, default=100, metavar="PERCENT",
                        help="aggregate workload CPU budget (1-100 percent; default: 100, uncapped for gameplay)")
    parser.add_argument("--host-bda-ledger", action="store_true",
                        help="retain a bounded host buffer-address ledger for GPU fault diagnosis")
    parser.add_argument("--gpu-memory-audit", action="store_true",
                        help="record allocation roles and memory-type selection for residency diagnosis; not timing acceptance")
    parser.add_argument("--expected-compiler-id", help="verify the release executable's effective native compiler identity before launch")
    operation_profile = parser.add_mutually_exclusive_group()
    operation_profile.add_argument("--gpu-operation-profile", action="store_true",
                                   help="capture legacy per-operation GPU timings; diagnostic, not timing acceptance")
    operation_profile.add_argument("--gpu-operation-causal-profile", action="store_true",
                                   help="capture up to 4096 draw/dispatch intervals while the bounded causal trace is active; diagnostic, not timing acceptance")
    parser.add_argument("--native-code", type=Path,
                        help="override the installed Rust-native guest library for diagnostics")
    parser.add_argument("--native-product", type=Path,
                        help="require the matching Rust-native execution product receipt")
    run_capture.arguments(parser)
    parser.add_argument("--report-to", action="append", type=destination, default=[],
                        metavar="SCOPE=TERMINAL", help="deliver one area-specific hc report after run exit (or build failure); repeat per owner")
    parser.add_argument("--checkpoint-to", type=destination, metavar="SCOPE=TERMINAL",
                        help="stage and 60-second reports to the integrating agent, not the workers")
    parser.add_argument("--memory-gib", type=int, help="optional tighter game RAM limit in GiB; aggregate run capped at 75 percent of physical RAM")
    parser.add_argument("--watch-address", type=lambda value: int(value, 0),
                        help="load mode: log hardware write-watchpoint hits at this guest address")
    parser.add_argument("--seconds", type=int, help="runtime after the final automatic key release, or first guest present for movie-only (default: 60)")
    parser.add_argument("--preparation-seconds", type=int, default=3600,
                        help="separate startup preparation ceiling (default 3600)")
    parser.add_argument("--observe-after-visual-failure-seconds", type=int, default=0,
                        help="keep recording after the first visual failure (max 300s, or the run budget for visible manual play; default: 0)")
    parser.add_argument("--input-delay", type=float, default=30,
                        help="minimum seconds before pressing A, from pipeline readiness in load mode "
                             "or first guest present in performance mode (default 30)")
    inputs = parser.add_mutually_exclusive_group()
    inputs.add_argument("--input-pulses", type=int, default=3,
                        help="timed A presses after the title movie (default 3: Continue, save, Load)")
    inputs.add_argument("--movie-only", dest="input_pulses", action="store_const", const=None,
                        help="disable automatic input for movie-only or externally controlled runs")
    parser.add_argument("--shop-loop", action="store_true",
                        help="walk through the shop doorway three times from the shop-front save")
    parser.add_argument("--pan-360", action="store_true",
                        help="execute an automated 360-degree right-stick camera pan as soon as Forest loads")
    parser.add_argument("--pan-360-frames", type=int, default=64, metavar="FRAMES",
                        help="guest presented frames to hold right stick during --pan-360 (default: 64)")
    parser.add_argument("--pan-360-delay", type=float, default=1.5, metavar="SECONDS",
                        help="seconds after post-input-visual-return before starting --pan-360 (default: 1.5)")
    parser.add_argument("--pan-360-stick", type=int, default=32767, metavar="AXIS",
                        help="right-stick X deflection in -32767..32767 for --pan-360 (default: 32767)")
    parser.add_argument("--record-video", nargs="?", const=12.0, type=float, default=None, metavar="SECONDS",
                        help="capture gameplay MP4 after Forest load (or first present in --movie-only); optional duration default 12s")
    parser.add_argument("--record-video-delay", type=float, default=5.0, metavar="SECONDS",
                        help="seconds to wait after scene trigger before recording video (default 5.0)")
    parser.add_argument("--record-video-fps", type=int, default=15, metavar="FPS",
                        help="target capture frame rate for --record-video (default 15)")
    parser.add_argument("--interrupt-at", type=int,
                        help="launch under GDB and interrupt at this wall-clock second for all-thread stacks")
    parser.add_argument("--game-root", type=Path, default=run_prewarm.DEFAULT_GAME_ROOT)
    parser.add_argument("--profile", type=Path, help="existing private game profile directory (default: build/profile-rust)")
    args = parser.parse_args()
    run_capture.validate(parser, args)
    if args.log and args.mode != "play":
        parser.error("--log applies only to play mode")
    if args.mode == "play" and args.private_display:
        parser.error("play mode uses the desktop display (or --visible-gamescope), not --private-display")
    if args.expected_compiler_id and not re.fullmatch("[0-9a-f]{64}", args.expected_compiler_id):
        parser.error("--expected-compiler-id must be a lowercase SHA256 identity")
    host_executable = ROOT / ("build/blood/zelda" if args.blood else "target/release/host")
    if args.blood:
        if args.expected_compiler_id:
            parser.error("--expected-compiler-id is for the Rust host")
        if args.profile is None:
            args.profile = ROOT / "build/profile-blood"
            args.profile.mkdir(mode=0o700, exist_ok=True)
    if args.host_executable is not None:
        if args.build:
            parser.error("--host-executable requires a retained binary, not --build")
        host_executable = args.host_executable.resolve()
        if not host_executable.is_file() or not os.access(host_executable, os.X_OK):
            parser.error(f"host executable unavailable: {host_executable}")
    seconds = args.seconds if args.seconds is not None else run_capture.DEFAULT_SECONDS
    if seconds < 1:
        parser.error("--seconds must be positive")
    if args.preparation_seconds < 1:
        parser.error("--preparation-seconds must be positive")
    manual_play = (args.visible_gamescope and args.input_pulses is None
                   and args.mode == "performance" and args.interrupt_at is None)
    observation_limit = max(300, seconds) if manual_play else 300
    if not 0 <= args.observe_after_visual_failure_seconds <= observation_limit:
        parser.error(f"--observe-after-visual-failure-seconds must be between 0 and {observation_limit}")
    if not math.isfinite(args.input_delay) or args.input_delay < 0:
        parser.error("--input-delay must be finite and nonnegative")
    if args.input_pulses is not None and args.input_pulses < 1:
        parser.error("--input-pulses requires a positive count")
    if args.shop_loop and (args.pan_360 or args.input_pulses != 3 or args.mode != "performance"):
        parser.error("--shop-loop requires performance mode, three menu presses and no camera pan")
    if args.pan_360:
        if args.input_pulses is None:
            parser.error("--pan-360 cannot be combined with --movie-only")
        if args.pan_360_frames < 1:
            parser.error("--pan-360-frames must be positive")
        if not math.isfinite(args.pan_360_delay) or args.pan_360_delay < 0:
            parser.error("--pan-360-delay must be finite and nonnegative")
        if not 0 < abs(args.pan_360_stick) <= 32767:
            parser.error("--pan-360-stick must be nonzero and within -32767..32767")
    if args.memory_gib is not None and args.memory_gib < 1:
        parser.error("--memory-gib must be positive")
    if args.watch_address is not None and (args.mode != "load" or args.watch_address <= 0):
        parser.error("--watch-address requires load mode and a positive address")
    if args.interrupt_at is not None and not 0 < args.interrupt_at <= seconds:
        parser.error("--interrupt-at requires 0 < time <= --seconds")
    if args.record_video is not None and (not math.isfinite(args.record_video) or args.record_video <= 0):
        parser.error("--record-video duration must be positive")
    if not math.isfinite(args.record_video_delay) or args.record_video_delay < 0:
        parser.error("--record-video-delay must be non-negative")
    if args.record_video_fps <= 0:
        parser.error("--record-video-fps must be positive")
    debugger = args.mode == "load" or args.interrupt_at is not None
    try:
        profile = select_profile(ROOT, args.profile)
        scoped_status = run_resources.enter(args.cpu_limit)
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        parser.error(str(error))
    if scoped_status is not None:
        return scoped_status
    os.chdir(ROOT)
    native_code = (args.native_code or ROOT / "build/compiled-guest/oot-rust-native.so").resolve()
    receipt = args.native_product
    if args.native_code is None and receipt is None:
        receipt = native_code.parent / (native_code.stem + "-objects") / "execution-product.json"
    try:
        native_identity = native_code_identity(native_code, receipt)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        parser.error(str(error))
    os.umask(0o077)
    if args.mode == "play":
        return run_play(args, host_executable, profile, native_code, native_identity)
    if (args.report_to or args.checkpoint_to) and not shutil.which("hc"):
        parser.error("report delivery requires hc")
    if len(set(args.report_to)) != len(args.report_to):
        parser.error("--report-to contains a duplicate scope and destination")
    nested_display = args.private_display or args.visible_gamescope
    display_tools = ("gamescope", "gamescopectl") if nested_display else ("hyprctl", "grim")
    for tool in (*display_tools, "pgrep", "systemd-run", *(["gdb"] if debugger else []),
                 *(["ffmpeg"] if args.record_video is not None else [])):
        if not shutil.which(tool):
            parser.error(f"required tool unavailable: {tool}")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/diagnostics" / (stamp + "-" + args.mode)
    out.mkdir(parents=True)
    run_resources.register_evidence(out)
    prune(out.parent, active=out)
    print(f"Run artifacts: {out}", flush=True)
    gate = VisualGate(out)
    observation = Observation(args.observe_after_visual_failure_seconds)
    gate.checkpoint("runner-started", 0)
    try:
        env = environment(os.environ,
                          gpu_memory_audit=args.gpu_memory_audit,
                          gpu_operation_profile=args.gpu_operation_profile or args.gpu_operation_causal_profile,
                          gpu_operation_causal_profile=args.gpu_operation_causal_profile)
    except ValueError as error:
        parser.error(str(error))
    env.setdefault("radv_cooperative_matrix2_nv", "true")
    slice_capture = prepare_slice_capture(native_identity, env, out)
    if debugger:
        env["ZELDA_GUEST_ORDINARY_RX"] = "1"
    causal_trigger = run_capture.causal_environment(args, env, out)
    env.pop("ZELDA_HOST_BDA_LEDGER", None)
    if args.host_bda_ledger:
        env["ZELDA_HOST_BDA_LEDGER"] = str(out / "host-bda-ledger.txt")
    manifest = dict(mode=args.mode, seconds=seconds, build_requested=args.build, profile=str(profile),
                    visual_failure_observation=observation.metadata(),
                    instrumentation=dict(
                        driver_trace={k: v for k, v in env.items() if run_gamescope.driver_trace_env(k)},
                        gpu_memory_audit=env.get("ZELDA_GPU_MEMORY_AUDIT") == "1",
                        gpu_operation_profile=env.get("ZELDA_GPU_OPERATION_PROFILE") == "1",
                        gpu_operation_causal_profile=env.get("ZELDA_GPU_OPERATION_PROFILE_CAUSAL") == "1",
                        cpu_stats=env.get("ZELDA_CPU_STATS") == "1",
                        frame_causal_armed="ZELDA_FRAME_CAUSAL_TRACE" in env),
                    shader_preparation=dict(policy="local", startup="desktop", live_cold="desktop"),
                    camera_pan_360=(dict(frames=args.pan_360_frames, delay=args.pan_360_delay, stick_x=args.pan_360_stick)
                                    if args.pan_360 else None),
                    cpu_budget=run_resources.settings(args.cpu_limit),
                    revision=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    dirty=subprocess.check_output(["git", "status", "--short"], text=True),
                    native_code=native_identity, shop_loop=args.shop_loop,
                    flags={k: v for k, v in env.items() if k.startswith(("ZELDA_", "TOTK_"))})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    live_input = out / "live-input.txt" if args.input_pulses else None
    route = None
    movement = None
    if live_input is not None:
        button(live_input, False)
        route = InputRoute(live_input, args.input_pulses, args.input_delay, args.mode)
        if args.shop_loop:
            movement = ShopLoop(live_input)
        elif args.pan_360:
            movement = CameraPan(live_input, frames=args.pan_360_frames,
                                 delay=args.pan_360_delay, stick_x=args.pan_360_stick)
        env["TOTK_LIVE_INPUT"] = str(live_input)
    observed_input = Path(env["TOTK_LIVE_INPUT"]) if env.get("TOTK_LIVE_INPUT") else None
    if args.build:
        jobs = max(1, int(manifest["cpu_budget"]["available_cpus"] * min(args.cpu_limit, 75) / 100))
        build_start = time.monotonic()
        gate.checkpoint("build-started", 0)
        build_code = build_host(args, host_executable, out, env, jobs)
        if build_code:
            gate.checkpoint("build-failed", 0, exit_code=build_code)
            verification(out)
            publish(out, args.report_to, "build")
            print(f"Build failed; game not started; artifacts: {out}", flush=True)
            return build_code
        gate.checkpoint("build-complete", 0, duration=time.monotonic() - build_start)
    manifest["executable"] = binary_identity(host_executable, args.expected_compiler_id, env)
    if args.build:
        run_host_build.attest_binary(out, manifest["executable"]["sha256"])
    manifest["launch_source"] = run_host_build.source_identity()
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    if args.expected_compiler_id and not manifest["executable"]["compiler_id_verified"]:
        (out / "result.json").write_text(json.dumps(dict(
            status="identity-mismatch", outcome="release executable did not report expected compiler identity")))
        verification(out)
        publish(out, args.report_to, "build")
        print(f"Compiler identity mismatch; game not started; artifacts: {out}", flush=True)
        return 1
    gate.checkpoint("prewarm-check-started", 0)
    try:
        prewarm_result = prepare_shaders(args, host_executable, profile, env, out)
    except (OSError, RuntimeError, ValueError) as error:
        gate.checkpoint("prewarm-failed", 0, error=str(error))
        (out / "result.json").write_text(json.dumps(dict(
            status="prewarm-failed", outcome=f"shader/pipeline prewarm failed: {error}")))
        verification(out)
        publish(out, args.report_to, "build")
        print(f"Prewarm failed; game not started: {error}; artifacts: {out}", flush=True)
        return 1
    manifest["prewarm"] = dict(status=prewarm_result["status"], reused=prewarm_result["reused"])
    gate.checkpoint("prewarm-ready", 0, status=prewarm_result["status"], reused=prewarm_result["reused"])
    command = host_arguments(args, host_executable, profile, native_code)
    host_command = list(command)
    # Runner deadlines separate archive preparation from the displayed workload.
    # A host wall-clock budget would expire during a legitimate cold compile.
    env.pop("ZELDA_RUN_LIMIT_MS", None)
    if debugger:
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
    backend = "gamescope-sdl" if args.visible_gamescope else "gamescope-headless"
    if nested_display:
        command = run_gamescope.wrap(command, env, out, visible=args.visible_gamescope,
                                     debugger=debugger)
    manifest.update(display=backend if nested_display else "desktop",
                    preparation_seconds=args.preparation_seconds,
                    visual_gate=dict(movie_fade_seconds=gate.grace, blank_seconds=gate.blank_seconds,
                                     startup_wall_seconds=gate.startup_seconds),
                    interrupt_at=args.interrupt_at, debugger=debugger,
                    input_delay=args.input_delay, input_pulses=args.input_pulses,
                    input_route="timed" if route else None,
                    memory_gib=args.memory_gib, command=command,
                    live_input=env.get("TOTK_LIVE_INPUT"),
                    flags={k: v for k, v in env.items() if k.startswith(("ZELDA_", "TOTK_"))})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    scoped = ["systemd-run", "--user", "--scope", "--slice=" + run_resources.current_slice()]
    if args.memory_gib is not None:
        scoped += ["-p", f"MemoryMax={args.memory_gib}G", "-p", "MemorySwapMax=0"]
    scoped += command
    stdout_name = "gdb.txt" if debugger else "display.out" if nested_display else "game.out"
    stderr_name = "runner.err" if debugger else "display.err" if nested_display else "game.err"
    with ExitStack() as cleanup, (out / stdout_name).open("x") as stdout, \
         (out / stderr_name).open("x") as stderr, (out / "input.log").open("x") as inputs:
        gate.checkpoint("shader-placement-local", 0, startup="desktop", live_cold="desktop")
        print("Shader compilation: desktop startup and live cold misses; server preparation is offline only", flush=True)
        launch_ns = time.monotonic_ns() if slice_capture else None
        proc = subprocess.Popen(scoped, env=env, stdout=stdout,
                                stderr=subprocess.STDOUT if debugger else stderr,
                                start_new_session=True)
        launcher = identity(proc.pid)
        host = cleanup.enter_context(HostProcess(proc.pid, host_command, out))
        start = time.monotonic()
        pid = None
        capture_lock = threading.Lock() if args.record_video is not None else None
        window_capture = WindowCapture(out, backend if nested_display else None, capture_lock=capture_lock)
        video_capture = (
            VideoCapture(
                out,
                args.record_video,
                delay_seconds=args.record_video_delay,
                fps=args.record_video_fps,
                prefer_gameplay=args.input_pulses is not None,
                gamescope_backend=backend if nested_display else None,
                capture_lock=capture_lock,
            )
            if args.record_video is not None
            else None
        )
        previous_memory = None
        gpu_log = cleanup.enter_context((out / "gpu-samples.jsonl").open("x"))
        next_gpu_sample = 0.0
        timed_out = False
        interrupted = False
        budget_stopped = False
        kill_escalated = False
        checkpoint_reported = False
        preparation_reported = False
        scene_reported = False
        visual_return_reported = False
        reported_events = len(gate.events)
        try:
            while proc.poll() is None:
                elapsed = time.monotonic() - start
                pid = host.find()
                gate.observe_log(elapsed)
                if route is not None:
                    budget = (args.preparation_seconds if route.finished_at is None
                              else route.finished_at + seconds)
                else:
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
                # The host's runtime deadline can itself be stuck behind the
                # replay lock. Stop the inferior, not the debugger/process group,
                # so the existing GDB post-run commands capture the real stall.
                interrupt_at = args.interrupt_at if args.interrupt_at is not None else deadline + 5
                if not interrupted and pid and ((gate.failure and not observing_failure) or
                                                (debugger and elapsed >= interrupt_at)):
                    if host.send(signal.SIGINT):
                        interrupted = True
                        (out / "interrupt.json").write_text(json.dumps(
                            dict(elapsed=elapsed, pid=pid, reason=gate.failure["reason"] if gate.failure else "requested stack capture" if args.interrupt_at is not None else
                                 "startup ceiling reached" if gate.boot_at is None else "gameplay runtime budget reached"), indent=2))
                        print(f"{elapsed:.0f}s: interrupted game for actual all-thread GDB stall capture", flush=True)
                if route is not None and not interrupted:
                    route.advance(gate, pid, elapsed, inputs)
                if movement is not None and not interrupted and route.finished_at is not None and not route.held:
                    movement.advance(gate, pid, elapsed, inputs)
                gate.observe_input(observed_input, elapsed)
                if (causal_trigger is not None and route is not None and route.started_at is not None
                        and elapsed >= route.started_at + args.frame_causal_on_input):
                    causal_trigger.touch(exist_ok=False)
                    gate.checkpoint("frame-causal-triggered", elapsed, trigger=str(causal_trigger))
                    causal_trigger = None
                memory = window_capture.observe(pid, elapsed, gate, stderr, memory_snapshot, route)
                if pid and gate.present_at is not None and elapsed >= next_gpu_sample:
                    next_gpu_sample = elapsed + 1.0
                    if (sample := gpu_sample(pid)) is not None:
                        gpu_log.write(json.dumps(dict(monotonic_ns=time.monotonic_ns(), elapsed=round(elapsed, 3),
                                                      **sample)) + "\n")
                        gpu_log.flush()
                if video_capture is not None:
                    video_capture.observe(pid, elapsed, gate, stderr)
                if memory is not None:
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
                    if (args.checkpoint_to and not visual_return_reported and
                            "post-input-visual-return" in gate.seen):
                        publish(out, [args.checkpoint_to], "checkpoint")
                        visual_return_reported = True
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
                time.sleep(movement.poll_seconds if movement is not None and movement.active else 0.4)
        finally:
            if movement is not None and movement.active:
                movement.release(pid, time.monotonic() - start, inputs, gate, cleanup=True)
            if route is not None and route.held:
                route.edge(False, pid, time.monotonic() - start, inputs, gate.present_frame, cleanup=True)
            elif live_input is not None:
                button(live_input, False)
            if video_capture is not None:
                video_capture.stop()
            kill_escalated = stop_launch(proc, launcher, host, out, debugger)
            if kill_escalated:
                gate.checkpoint("runner-escalated-stop", time.monotonic() - start,
                                reason="owned host or launcher did not exit after SIGTERM",
                                signal="SIGKILL", receipt="runner-stop.json")
        if slice_capture:
            finish_slice_capture(out, slice_capture, launch_ns, time.monotonic_ns(),
                                 route.a3_release_ns if route else None)
        code = (run_gamescope.exit_code(out, proc.returncode)
                if nested_display else proc.returncode)
        (out / "exit.txt").write_text(str(code) + "\n")
    if video_capture is not None:
        video_capture.encode()
    result, exit_code = finish(out, gate, args.mode, code, timed_out,
                               interrupted, budget_stopped, kill_escalated,
                               incomplete_route=args.shop_loop and not movement.done)
    prune(out.parent, active=out)
    try:
        update_roster(out, profile)
    except (OSError, ValueError, KeyError) as error:
        print(f"Observed shader roster not updated: {error}", file=sys.stderr)
    publish(out, args.report_to, "exit")
    if window_capture.latest:
        print(f"Last game-window capture: {window_capture.latest} at {window_capture.last_at:.1f}s; scene unverified")
    if video_capture is not None:
        if video_capture.encoded:
            print(f"Gameplay video: {video_capture.video_path} ({video_capture.meta_path})")
        elif video_capture.error:
            print(f"Gameplay video failed: {video_capture.error}")
    print(f"{result['outcome']}; game exit {code}; artifacts: {out}")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
