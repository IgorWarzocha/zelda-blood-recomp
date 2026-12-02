"""Record a manual workspace-5 run and photograph the game once per neutral pause.

Launch via hc run --bg -- python3 tools/record-gamepad-route.py.
Requires python-evdev and evemu. --device selects an evdev gamepad if several
are connected. No automatic menu presses. Close the game to finish the take.
If the logical clock stalls, the recorder warns without stopping the game.
The raw take stays on disk, even when the timing verdict fails.

Review from the repository root (no game launch):
  python3 -m tools.diagnostics.review_gamepad_route TAKE --contact-sheet
  python3 tools/record-gamepad-route.py --check-route --source-run RUN --reference-images PNG_DIR --trial TRIAL
With no TAKE, --check-route uses the committed Kokiri Forest input. A headless
--replay is a delivery trial, not proof that the checkpoints match.
"""

import argparse
from contextlib import closing
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess
import sys
import time

from diagnostics._gamepad_readiness import RecorderClock
from diagnostics._gamepad_route import ABS, KEY, CANONICAL_ROUTE, DEFAULT_PAUSE_SECONDS, Pauses, axis_active, read_evemu
import run_gamescope


ROOT = Path(__file__).resolve().parents[1]


def device_path(requested):
    import evdev

    if requested:
        return requested
    pads = []
    for name in evdev.list_devices():
        with closing(evdev.InputDevice(name)) as device:
            if evdev.ecodes.BTN_GAMEPAD in device.capabilities().get(KEY, ()):
                pads.append(name)
    if len(pads) != 1:
        raise SystemExit(f"Expected one gamepad, found {pads}. Select one with --device.")
    return pads[0]


def host_for_take(out, *, required=True):
    # Bind the game to this unique recording, never the desktop/active window.
    marker = os.fsencode(f"DKB_INPUT_RECORD={out / 'guest-input.txt'}")
    matches = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "host"],
                             text=True, capture_output=True, check=False)
    for word in matches.stdout.split():
        pid = int(word)
        try:
            if marker in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0"):
                return pid
        except FileNotFoundError:
            pass
    if required:
        raise RuntimeError("No live host belonging to this take")


def photograph(out, index, log, pause_seconds):
    row = dict(pause=index, detected_monotonic_ns=time.monotonic_ns(), pause_seconds=pause_seconds)
    path = out / f"pause-{index:03}.png"
    try:
        display = run_gamescope.display(host_for_take(out))
        if run_gamescope.capture(display, path, sys.stderr):
            raise RuntimeError("Gamescope did not return a complete PNG")
        row.update(image=path.name)
    except (RuntimeError, OSError, ValueError, subprocess.SubprocessError) as error:
        row.update(error=str(error))
    row["finished_monotonic_ns"] = time.monotonic_ns()
    print(json.dumps(row), file=log, flush=True)
    print(row, flush=True)


def record(args, pad, out, raw, log, clock):
    axes = dict(pad.capabilities().get(ABS, []))
    pauses = Pauses(args.pause_seconds)
    now = time.monotonic()
    for code in pad.active_keys():
        pauses.event(now, KEY, code, True)
    for code, info in axes.items():
        pauses.event(now, ABS, code, axis_active(code, info.value, info))
    env = os.environ | {"DKB_INPUT_RECORD": str(out / "guest-input.txt")}
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT", "INPUT_REPLAY"):
            env.pop(prefix + key, None)
    command = [sys.executable, str(ROOT / "tools/run-game.py"), "performance",
               "--visible-gamescope", "--movie-only", "--cpu-limit", str(args.cpu_limit),
               "--seconds", str(args.seconds),
               "--observe-after-visual-failure-seconds", str(args.seconds)]
    game = subprocess.Popen(command, cwd=ROOT, env=env)
    index = 0
    releases, check_at, run_dir = 0, now, None
    try:
        with os.fdopen(os.pidfd_open(game.pid), "rb", buffering=0) as runner, \
             os.fdopen(os.pidfd_open(raw.pid), "rb", buffering=0) as recorder:
            while True:
                deadline = check_at if pauses.due is None else min(check_at, pauses.due)
                wait = max(0, deadline - time.monotonic())
                ready, _, _ = select.select([pad, runner, recorder], [], [], wait)
                if runner in ready:
                    return game.wait()
                if recorder in ready:
                    raise RuntimeError(f"Raw input recorder exited early: {raw.wait()}")
                if pad in ready:
                    for event in pad.read():
                        if event.type == KEY:
                            active = event.value != 0
                        elif event.type == ABS and event.code in axes:
                            active = axis_active(event.code, event.value, axes[event.code])
                        else:
                            continue
                        releases += not active and (event.type, event.code) in pauses.held
                        pauses.event(time.monotonic(), event.type, event.code, active)
                if time.monotonic() >= check_at:
                    check_at = time.monotonic() + 2
                    previous = clock.verdict["status"]
                    try:
                        if run_dir is None and (pid := host_for_take(out, required=False)) is not None:
                            log_path = Path(os.readlink(f"/proc/{pid}/fd/2"))
                            if log_path.name == "game.err":
                                run_dir = log_path.parent
                                (out / "owned-run.txt").write_text(f"{run_dir}\n")
                        if run_dir is not None:
                            clock.observe(run_dir, releases)
                    except (OSError, ValueError, KeyError) as error:
                        clock.verdict = dict(status="unverified", reason=str(error))
                    status = clock.verdict["status"]
                    if status != previous and status in ("stalled", "missing"):
                        print(f"Logical input clock {status}: {clock.verdict['reason']}. "
                              "Manual play and raw recording are still running.", file=sys.stderr, flush=True)
                if pauses.fire(time.monotonic()):
                    index += 1
                    photograph(out, index, log, args.pause_seconds)
    finally:
        stop_game(game, out)


def stop_game(game, out):
    if game.poll() is None:
        try:
            pid = host_for_take(out)
            fd = os.pidfd_open(pid)
            try:
                if host_for_take(out) == pid:
                    signal.pidfd_send_signal(fd, signal.SIGTERM)
            finally:
                os.close(fd)
        except (ProcessLookupError, RuntimeError):
            # Runner owns its session and may still be preparing the host.
            game.send_signal(signal.SIGINT)
        game.wait()


def replay(args, out):
    from diagnostics._gamepad_replay import route_report
    from run_input_route import write_live_input

    plan, source = route_plan(args, args.replay)
    if any("image" not in row for row in plan.pauses.values()):
        raise ValueError("trial needs named pause anchors for every checkpoint")
    profile_source = Path(plan.manifest["profile"]).resolve(strict=True)
    out.mkdir(mode=0o700, parents=True)
    profile = out / "profile"
    profile.mkdir(mode=0o700)
    for name in ("account.uid", "totk.ini"):
        shutil.copy2(profile_source / name, profile / name)
    shutil.copytree(profile_source / "save", profile / "save")
    copied = {}
    for path in sorted(profile.rglob("*")):
        if path.is_file():
            with path.open("rb") as stream:
                copied[str(path.relative_to(profile))] = hashlib.file_digest(stream, "sha256").hexdigest()
    (out / "profile-source.json").write_text(json.dumps(dict(path=str(profile_source), copied=copied), indent=2) + "\n")
    # Keep guest save/settings writes private; reuse the warm shader cache.
    (profile / "shader-cache").symlink_to(profile_source / "shader-cache", target_is_directory=True)
    spool = out / "input-replay.txt"
    spool.touch(exist_ok=False)
    env = os.environ.copy()
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT", "INPUT_RECORD", "INPUT", "INPUT_REPLAY"):
            env.pop(prefix + key, None)
    # Ordinary live input is bypassed by the replay owner. The runner still
    # uses its path to witness an external controller request during load.
    env.update(DKB_LIVE_INPUT=str(spool), DKB_INPUT_REPLAY=str(spool),
               DKB_INPUT_RECORD=str(out / "guest-input.txt"), DKB_INPUT="none")
    env["ZELDA_NPAD_PUBLICATION"] = str(out / "npad-publication.tsv")
    native = plan.manifest["native_code"]
    command = [sys.executable, str(ROOT / "tools/run-game.py"), "performance",
               "--private-display", "--movie-only", "--cpu-limit", str(args.cpu_limit),
               "--profile", str(profile),
               "--native-code", native["path"], "--seconds", str(math.ceil(plan.end - plan.first) + 16)]
    if args.build:
        command += ["--build"]
    elif args.host_executable is not None:
        command += ["--host-executable", str(args.host_executable.resolve(strict=True))]
    if product := native.get("product"):
        command += ["--native-product", product["receipt"]]
    print(f"Headless route replay: {out}", flush=True)
    game = subprocess.Popen(command, cwd=ROOT, env=env)
    try:
        with (out / "replay.jsonl").open("x") as log:
            plan.run(out, game, lambda: host_for_take(out, required=False), spool, log, build=args.build)
        code = game.wait()
        verdict = route_report(plan, source, out)
        report_path = out / "route-readiness.json"
        report_path.write_text(json.dumps(verdict, indent=2) + "\n")
        print(f"Replay is not qualified: {report_path}", file=sys.stderr, flush=True)
        return code or 2
    finally:
        write_live_input(spool, "")
        stop_game(game, out)


def route_plan(args, take):
    from diagnostics._gamepad_replay import Replay

    source = args.source_run.resolve(strict=True) if args.source_run is not None else None
    references = args.reference_images.resolve(strict=True) if args.reference_images is not None else None
    return Replay(take.resolve(strict=True), source, args.load_after_pause, args.pause_seconds,
                  args.source_deadzone / 100, references), source


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--device", help="gamepad /dev/input/eventN or by-id event symlink")
    parser.add_argument("--seconds", type=int, default=1800, help="manual recording budget from first present")
    parser.add_argument("--pause-seconds", type=float, default=DEFAULT_PAUSE_SECONDS)
    parser.add_argument("--cpu-limit", type=int, default=99)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--replay", type=Path, metavar="TAKE", help="run an unqualified headless delivery trial")
    mode.add_argument("--check-route", nargs="?", type=Path, metavar="TAKE", const=CANONICAL_ROUTE,
                      help="check the route and supplied receipts offline (default take: Kokiri Forest)")
    parser.add_argument("--source-run", type=Path, metavar="RUN", help="runner receipt for the original take")
    parser.add_argument("--reference-images", type=Path, metavar="DIR", help="private source checkpoint PNG directory")
    parser.add_argument("--trial", type=Path, metavar="DIR", help="private replay receipt and PNG directory for --check-route")
    binary = parser.add_mutually_exclusive_group()
    binary.add_argument("--build", action="store_true", help="rebuild the Rust host before the replay trial")
    binary.add_argument("--host-executable", type=Path, help="exact retained host executable for the replay trial")
    parser.add_argument("--load-after-pause", type=int, help="last pause before the recorded three load presses")
    parser.add_argument("--source-deadzone", type=float, default=8, metavar="PERCENT",
                        help="recorded pad dead zone for the physical-axis mapping (default: %(default)s)")
    args = parser.parse_args()
    if not 0 < args.pause_seconds < float("inf") or args.seconds < 1 or not 1 <= args.cpu_limit <= 100:
        parser.error("invalid pause, run duration or CPU limit")
    if (args.replay or args.check_route) and (args.device or not 0 <= args.source_deadzone <= 50):
        parser.error("route modes require a valid source dead zone and no --device")
    if args.replay and args.source_run is None:
        parser.error("--replay requires --source-run")
    if (args.build or args.host_executable) and not args.replay:
        parser.error("--build and --host-executable require --replay")
    if args.trial and not args.check_route:
        parser.error("--trial requires --check-route")
    if not (args.replay or args.check_route) and (args.source_run or args.reference_images or args.load_after_pause is not None):
        parser.error("source receipt, references and load boundary require --replay or --check-route")
    if args.check_route:
        from diagnostics._gamepad_replay import route_report

        try:
            plan, source = route_plan(args, args.check_route)
            trial = args.trial.resolve(strict=True) if args.trial is not None else None
            print(json.dumps(route_report(plan, source, trial), indent=2))
            return 2  # These receipts alone cannot qualify checkpoint landmarks or input poll time.
        except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
            parser.exit(2, f"Route check incomplete: {error}\n")
    if subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "host"],
                      stdout=subprocess.DEVNULL).returncode == 0:
        parser.error("another host is already running")
    label = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/gamepad-routes" / (f"{label}-replay" if args.replay else label)
    if args.replay:
        try:
            return replay(args, out)
        except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
            parser.exit(2, f"Replay incomplete: {error}\n")
    import evdev

    clock = RecorderClock(out / "guest-input.txt")
    with closing(evdev.InputDevice(device_path(args.device))) as pad:
        out.mkdir(mode=0o700, parents=True)
        print(f"Recording {pad.name}: {out}", flush=True)
        with (out / "xbox.evemu").open("xb") as events, (out / "pauses.jsonl").open("x") as log:
            raw = subprocess.Popen(["stdbuf", "-oL", "evemu-record", pad.path], stdout=events)
            try:
                code = record(args, pad, out, raw, log, clock)
            finally:
                if raw.poll() is None:
                    raw.terminate()
                raw.wait()
    try:
        axes, _, packets = read_evemu(out / "xbox.evemu")
        acted = any((kind == KEY and value != 0) or (kind == ABS and axis_active(axis, value, axes[axis]))
                    for _, kind, axis, value in packets)
        raw_evidence = dict(status="timed" if acted and packets[-1][0] > packets[0][0] else "unverified",
                            events=len(packets), span_seconds=packets[-1][0] - packets[0][0])
    except (OSError, ValueError, KeyError) as error:
        raw_evidence = dict(status="invalid", reason=str(error))
    failed = raw_evidence["status"] == "invalid" or clock.verdict["status"] in ("stalled", "missing")
    report = dict(raw_timed_evidence=raw_evidence, logical_sample_timing=clock.verdict,
                  replay_delivery=dict(status="not-tested"), checkpoints=dict(status="unverified"),
                  replay_readiness="failed" if failed else "unverified")
    path = out / "route-readiness.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(f"Recording preserved: raw {raw_evidence['status']}; logical timing {clock.verdict['status']}; "
          f"replay unqualified. {path}", file=sys.stderr, flush=True)
    return code or (0 if raw_evidence["status"] == "timed" and clock.verdict["status"] == "advancing" else 2)


if __name__ == "__main__":
    sys.exit(main())
