"""Record a manual workspace-5 run and photograph the game once per neutral pause.

Launch via hc run --bg -- python3 tools/record-gamepad-route.py.
Requires python-evdev and evemu. --device selects an evdev gamepad if several
are connected. Wait for "Ready to record" before playing. There are no
automatic presses or pause limits. Close the game to finish the take.
The raw take and starting profile stay private, even if verification fails.

Review from the repository root (no game launch):
  python3 -m tools.diagnostics.review_gamepad_route TAKE --contact-sheet
  python3 tools/record-gamepad-route.py --check-route --source-run RUN --reference-images PNG_DIR --trial TRIAL
With no TAKE, --check-route uses the committed Kokiri Forest input. A headless
--replay is a delivery trial, not proof that the checkpoints match.
"""

import argparse
from contextlib import ExitStack, closing
from dataclasses import replace
from datetime import datetime, timezone
import fcntl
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

from diagnostics._gamepad_readiness import NPAD_FILENAME, PublicationClock, read_jsonl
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


def host_for_take(out, *, required=True, game_log=False):
    # Bind the game to this unique recording, never the desktop/active window.
    marker = os.fsencode(f"ZELDA_NPAD_PUBLICATION={out / NPAD_FILENAME}")
    matches = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "host"],
                             text=True, capture_output=True, check=False)
    for word in matches.stdout.split():
        pid = int(word)
        try:
            if (marker in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
                    and (not game_log or Path(os.readlink(f"/proc/{pid}/fd/2")).name == "game.err")):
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


def copy_profile(source, target):
    target.mkdir(mode=0o700)
    for name in ("account.uid", "totk.ini"):
        shutil.copy2(source / name, target / name)
    shutil.copytree(source / "save", target / "save")


def hash_profile(profile):
    receipts = {}
    for path in sorted(profile.rglob("*")):
        if path.is_file():
            with path.open("rb") as stream:
                receipts[str(path.relative_to(profile))] = hashlib.file_digest(stream, "sha256").hexdigest()
    return receipts


def manual_profile(out):
    source = (ROOT / "build/profile-rust").resolve(strict=True)
    starting, profile = out / "profile-start", out / "profile"
    with (source / "native-profile.lock").open("a+b") as lease:
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise RuntimeError("the starting profile is in use") from error
        journal = source / "save-tx"
        if journal.is_dir() and any(
                entry.name != "work" for entry in journal.iterdir()):
            raise RuntimeError("starting save has an unsettled journal; open and close the normal game first")
        copy_profile(source, starting)
    copy_profile(starting, profile)
    (profile / "shader-cache").symlink_to(source / "shader-cache", target_is_directory=True)
    (out / "profile-source.json").write_text(json.dumps(dict(
        path=str(source), initial_profile=str(starting), working_profile=str(profile),
        copied=hash_profile(starting)), indent=2) + "\n")
    return profile


def pause_publications(out):
    """Join pause receipt timestamps to the surrounding observed publications."""
    rows = read_jsonl(out / "pauses.jsonl")
    if not rows:
        return
    with (out / NPAD_FILENAME).open() as trace:
        next(trace)
        next(trace)

        def observations():
            for line in trace:
                ordinal, counter, *_, before, after = line.rstrip("\n").split("\t")
                yield dict(ordinal=int(ordinal), guest_counter=None if counter == "-" else int(counter),
                           monotonic_before_ns=int(before), monotonic_after_ns=int(after))

        observed = iter(observations())
        previous, current = None, next(observed, None)
        for row in rows:
            pause = row["detected_monotonic_ns"]
            while current is not None and current["monotonic_after_ns"] <= pause:
                previous, current = current, next(observed, None)
            row["last_observation_before_pause"] = previous
            row["next_or_overlapping_observation"] = current
    (out / "pause-publications.json").write_text(json.dumps(rows, indent=2) + "\n")


def record(args, pad, out, raw, log, clock, profile):
    axes = dict(pad.capabilities().get(ABS, []))
    pauses = Pauses(args.pause_seconds)
    now = time.monotonic()
    for code in pad.active_keys():
        pauses.event(now, KEY, code, True)
    for code, info in axes.items():
        pauses.event(now, ABS, code, axis_active(code, info.value, info))
    env = os.environ | {"DKB_INPUT_RECORD": str(out / "guest-input.txt"),
                        "ZELDA_NPAD_PUBLICATION": str(out / NPAD_FILENAME)}
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT", "INPUT_REPLAY", "INPUT_NPAD_REPLAY"):
            env.pop(prefix + key, None)
    command = [sys.executable, str(ROOT / "tools/run-game.py"), "performance",
               "--visible-gamescope", "--movie-only", "--cpu-limit", str(args.cpu_limit),
               "--seconds", str(args.seconds), "--profile", str(profile),
               "--observe-after-visual-failure-seconds", str(args.seconds)]
    if args.build:
        command += ["--build"]
    elif args.host_executable is not None:
        command += ["--host-executable", str(args.host_executable.resolve(strict=True))]
    game = subprocess.Popen(command, cwd=ROOT, env=env)
    index = 0
    check_at, bind_deadline, run_dir, armed, actuated = now, None, None, False, False
    try:
        with os.fdopen(os.pidfd_open(game.pid), "rb", buffering=0) as runner, \
             os.fdopen(os.pidfd_open(raw.pid), "rb", buffering=0) as recorder:
            while True:
                deadline = check_at if not armed or pauses.due is None else min(check_at, pauses.due)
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
                        pauses.event(time.monotonic(), event.type, event.code, active)
                if time.monotonic() >= check_at:
                    check_at = time.monotonic() + 1
                    if run_dir is None and (pid := host_for_take(out, required=False)) is not None:
                        try:
                            log_path = Path(os.readlink(f"/proc/{pid}/fd/2"))
                            if log_path.name != "game.err":
                                raise RuntimeError("owned host has no dedicated game.err")
                            run_dir = log_path.parent
                            manifest = json.loads((run_dir / "run.json").read_text())
                            exe = manifest["executable"]
                            if (not os.path.samestat(Path(f"/proc/{pid}/exe").stat(), Path(exe["path"]).stat())
                                    or Path(manifest["profile"]) != profile):
                                raise RuntimeError("owned process does not match runner executable/profile")
                        except FileNotFoundError:
                            run_dir = None
                            continue
                        (out / "owned-run.txt").write_text(f"{run_dir}\n")
                        (out / "capture-identity.json").write_text(json.dumps(dict(
                            take=out.name, host_pid=pid, run=str(run_dir), executable=exe,
                            native_code=manifest["native_code"], profile=str(profile)), indent=2) + "\n")
                        bind_deadline = time.monotonic() + 60
                    clock.observe()
                    if clock.failure:
                        raise RuntimeError(f"guest publication trace failed: {clock.failure}")
                    if not armed and bind_deadline is not None and time.monotonic() >= bind_deadline:
                        raise RuntimeError("no advancing guest publication from selected controller; do not play")
                    if not armed and run_dir is not None and clock.ready:
                        armed = True
                        pauses.due = None
                        print(f"Ready to record: {clock.controller}; guest publication and clock verified.",
                              flush=True)
                    if armed and not actuated and clock.non_neutral:
                        actuated = True
                        print("Controller input reached the guest.", flush=True)
                if armed and pauses.fire(time.monotonic()):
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
    copy_profile(profile_source, profile)
    (out / "profile-source.json").write_text(json.dumps(dict(
        path=str(profile_source), copied=hash_profile(profile)), indent=2) + "\n")
    # Keep guest save/settings writes private; reuse the warm shader cache.
    (profile / "shader-cache").symlink_to(profile_source / "shader-cache", target_is_directory=True)
    spool = out / "input-replay.txt"
    spool.touch(exist_ok=False)
    env = os.environ.copy()
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT", "INPUT_RECORD", "INPUT", "INPUT_REPLAY",
                    "INPUT_REPLAY_OBSERVED", "INPUT_NPAD_REPLAY"):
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


def timed_npad(args, out):
    from diagnostics._npad_replay import capture, plan
    from diagnostics._replay_warm import check_run, warm_requirements

    take = args.npad_replay.resolve(strict=True)
    private = args.reference_images.resolve(strict=True)
    source = args.source_run.resolve(strict=True)
    provenance = json.loads((take / "route.json").read_text())
    if (provenance["source_take"], provenance["source_run"]) != (private.name, source.name) or (
            Path((private / "owned-run.txt").read_text().strip()).resolve() != source):
        raise ValueError("private source receipt does not belong to the take")
    if json.loads((private / "route-readiness.json").read_text())["recording_readiness"] != "verified":
        raise ValueError("source recording was not verified and closed")
    route = plan(take, private)
    total_checkpoints = len(route.checkpoints)
    if args.route_stop_after is not None:
        prefix = args.route_stop_after
        if not 1 <= prefix <= total_checkpoints:
            raise ValueError("stop checkpoint is outside the attested route")
        route = replace(route, legs=route.legs[:prefix], checkpoints=route.checkpoints[:prefix])
    receipt = json.loads((private / "profile-source.json").read_text())
    starting = (private / "profile-start").resolve(strict=True)
    if Path(receipt["initial_profile"]).resolve() != starting or hash_profile(starting) != receipt["copied"]:
        raise ValueError("private frozen profile no longer matches the source receipt")
    source_run = json.loads((source / "run.json").read_text())
    if source_run["display"] != "gamescope-sdl" or source_run["cpu_budget"]["percent"] != args.cpu_limit:
        raise ValueError("replay expected an SDL Gamescope source with matching CPU budget")
    native = source_run["native_code"]
    warm = warm_requirements(source, args.expected_compiler_id)
    cache_only = not args.route_allow_live_compile
    host = args.host_executable.resolve(strict=True)
    if host.name != "host":
        raise ValueError("retain the timed replay executable as 'host' for PID/receipt binding")
    out.mkdir(mode=0o700, parents=True)
    profile = out / "profile"
    copy_profile(starting, profile)
    if hash_profile(profile) != receipt["copied"]:
        raise ValueError("failed to clone the frozen starting profile")
    cache = (args.mounted_route_cache or args.prepared_cache).resolve(strict=True)
    if not cache.is_dir():
        raise ValueError("prepared shader cache is not a directory")
    (profile / "shader-cache").symlink_to(cache, target_is_directory=True)
    (out / "profile-source.json").write_text(json.dumps(receipt, indent=2) + "\n")
    (out / "cache-source.json").write_text(json.dumps(dict(
        view=str(cache), selected=str(args.prepared_cache.resolve()),
        shared_readonly_lower=str(args.route_cache_lower.resolve()) if args.mounted_route_cache else None,
    ), indent=2) + "\n")
    spool = out / "input-replay.txt"
    spool.touch(exist_ok=False)
    env = os.environ.copy()
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT", "INPUT_RECORD", "INPUT", "INPUT_REPLAY", "INPUT_NPAD_REPLAY"):
            env.pop(prefix + key, None)
    env.update(DKB_INPUT="none", DKB_INPUT_REPLAY=str(spool), DKB_LIVE_INPUT=str(spool),
               DKB_INPUT_REPLAY_OBSERVED="1",
               ZELDA_NPAD_PUBLICATION=str(out / NPAD_FILENAME))
    if cache_only:
        env["ZELDA_REPLAY_CACHE_ONLY"] = "1"
    else:
        env.pop("ZELDA_REPLAY_CACHE_ONLY", None)
    seconds = math.ceil(route.legs[-1][0] / 1e9) + 45
    backend = "gamescope-sdl" if args.route_visible else "gamescope-headless"
    command = [sys.executable, str(ROOT / "tools/run-game.py"), "performance",
               "--visible-gamescope" if args.route_visible else "--private-display",
               "--movie-only", "--cpu-limit", str(args.cpu_limit),
               "--profile", str(profile), "--native-code", native["path"], "--seconds", str(seconds),
               "--host-executable", str(host),
               "--expected-compiler-id", warm["compiler"],
               "--observe-after-visual-failure-seconds", str(seconds)]
    if args.route_gpu_timeline:
        command += ["--frame-causal-manual", "--frame-causal-whole-seconds", str(args.route_gpu_timeline)]
    if args.route_video:
        # A visual trial, not an FPS run. Start before first recorded movement
        # and continue through the final possible recorded text.
        movement = route.legs[3][1][0][0] / 1e9
        command += ["--record-video", str(seconds - movement),
                    "--record-video-delay", str(max(0, movement - 7))]
    if product := native.get("product"):
        command += ["--native-product", product["receipt"]]
    # Keep the existing replay-path marker for evidence collectors. The live
    # run receipt names the validated display backend.
    print(f"Timed replay ({backend}): {out}" if args.route_visible else f"Timed headless replay: {out}",
          flush=True)
    with ExitStack() as owned:
        pid, host_fd = None, None

        def bind_host():
            nonlocal pid, host_fd
            if pid is None and (found := host_for_take(out, required=False, game_log=True)) is not None:
                try:
                    fd = os.pidfd_open(found)
                except ProcessLookupError:
                    return None
                owned.callback(os.close, fd)
                if host_for_take(out, required=False, game_log=True) != found:
                    raise RuntimeError("owned host changed during binding")
                pid, host_fd = found, fd
            return pid

        game = subprocess.Popen(command, cwd=ROOT, env=env)
        try:
            captures, failure = capture(out, route, private, game, bind_host, spool,
                                        native_sha=native["sha256"], profile=profile, compiler=warm["compiler"],
                                        cache_only=cache_only, backend=backend)
        finally:
            if game.poll() is None:
                if host_fd is not None:
                    try:
                        signal.pidfd_send_signal(host_fd, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                else:
                    game.send_signal(signal.SIGINT)
                try:
                    game.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    # The runner owns the scoped process tree and its real
                    # display-child receipt, even when the host ignores TERM.
                    game.send_signal(signal.SIGINT)
                    game.wait(timeout=25)
    runner = out / "owned-run.txt"
    clean_stop, cache_check = False, None
    if runner.is_file():
        run = Path(runner.read_text().strip())
        try:
            cache_check = check_run(run, warm, cache_only=cache_only)
        except (OSError, ValueError, KeyError) as error:
            cache_check = dict(qualified=False, problems=[str(error)])
        if (run / "display-result.json").is_file() and (run / "runner-stop.json").is_file():
            display = json.loads((run / "display-result.json").read_text())
            clean_stop = (display["child_exit"] == display["compositor_exit"] == 0
                          and not display["receipt_error"]
                          and not json.loads((run / "runner-stop.json").read_text())["escalated"])
    pending = [c["checkpoint"] for c in captures if c["status"] == "ambiguous" and "operator" not in c]
    complete = (not failure and clean_stop and cache_check and cache_check.get("identity_qualified")
                and len(captures) == len(route.checkpoints))
    route_match = ("pending review" if pending else "verified") if complete else "unqualified"
    verdict = dict(first_miss=failure, checkpoints=captures, required_checkpoints=len(route.checkpoints),
                   runner_exit=game.returncode, clean_stop=clean_stop, warm=cache_check,
                   execution_policy="cache-only" if cache_only else "live-compilation-diagnostic",
                   source_display=source_run["display"], replay_display=backend,
                   route_match=route_match if len(route.checkpoints) == total_checkpoints else "not-run",
                   full_route_checkpoints=total_checkpoints,
                   prefix_match=route_match if len(route.checkpoints) < total_checkpoints else None,
                   pending_visual_review=pending, glyphs="requires separate review")
    (out / "route-readiness.json").write_text(json.dumps(verdict, indent=2) + "\n")
    print(f"Timed replay receipt: {out / 'route-readiness.json'}", flush=True)
    return 0 if route_match == "verified" else 2


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--device", help="gamepad /dev/input/eventN or by-id event symlink")
    parser.add_argument("--seconds", type=int, default=1800, help="manual recording budget from first present")
    parser.add_argument("--pause-seconds", type=float, default=DEFAULT_PAUSE_SECONDS)
    parser.add_argument("--cpu-limit", type=int, default=99)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--replay", type=Path, metavar="TAKE", help="run an unqualified headless delivery trial")
    mode.add_argument("--npad-replay", type=Path, metavar="TAKE", help="replay recorded guest control timing")
    mode.add_argument("--check-route", nargs="?", type=Path, metavar="TAKE", const=CANONICAL_ROUTE,
                      help="check the route and supplied receipts offline (default take: Kokiri Forest)")
    parser.add_argument("--source-run", type=Path, metavar="RUN", help="runner receipt for the original take")
    parser.add_argument("--reference-images", type=Path, metavar="DIR", help="private source checkpoint PNG directory")
    parser.add_argument("--trial", type=Path, metavar="DIR", help="private replay receipt and PNG directory for --check-route")
    parser.add_argument("--prepared-cache", type=Path, help="prepared private cache for timed replay")
    parser.add_argument("--route-cache-lower", type=Path,
                        help="lease this read-only shader cache below the private --prepared-cache delta")
    parser.add_argument("--route-cache-check", action="store_true",
                        help="verify the private cache mount without starting the game")
    parser.add_argument("--mounted-route-cache", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--expected-compiler-id",
                        help="attested candidate compiler for timed replay (default: source compiler)")
    parser.add_argument("--route-video", action="store_true", help="capture the timed route for transient glyph review")
    parser.add_argument("--route-visible", action="store_true",
                        help="run the timed replay in visible Gamescope on workspace 5")
    parser.add_argument("--route-allow-live-compile", action="store_true",
                        help="diagnostic only: replay exact controls without claiming a warm route")
    parser.add_argument("--route-gpu-timeline", type=int, choices=range(1, 121), metavar="SECONDS",
                        help="record the queue/present timeline starting at first guest present (1–120s)")
    parser.add_argument("--route-stop-after", type=int, metavar="CHECKPOINT",
                        help="live-compilation diagnostic: stop after this original neutral checkpoint")
    binary = parser.add_mutually_exclusive_group()
    binary.add_argument("--build", action="store_true", help="rebuild the Rust host before running")
    binary.add_argument("--host-executable", type=Path, help="exact retained host executable to run")
    parser.add_argument("--load-after-pause", type=int, help="last pause before the recorded three load presses")
    parser.add_argument("--source-deadzone", type=float, default=8, metavar="PERCENT",
                        help="recorded pad dead zone for the physical-axis mapping (default: %(default)s)")
    args = parser.parse_args()
    if not 0 < args.pause_seconds < float("inf") or args.seconds < 1 or not 1 <= args.cpu_limit <= 100:
        parser.error("invalid pause, run duration or CPU limit")
    if (args.replay or args.check_route) and (args.device or not 0 <= args.source_deadzone <= 50):
        parser.error("route modes require a valid source dead zone and no --device")
    if (args.replay or args.npad_replay) and args.source_run is None:
        parser.error("replay requires --source-run")
    if args.npad_replay and (args.device or not (args.reference_images and args.host_executable and args.prepared_cache)):
        parser.error("timed replay requires private --reference-images, --host-executable and --prepared-cache")
    if args.route_stop_after is not None and not args.route_allow_live_compile:
        parser.error("--route-stop-after requires --route-allow-live-compile")
    if args.route_cache_lower is None and (args.route_cache_check or args.mounted_route_cache):
        parser.error("--route-cache-check requires --route-cache-lower")
    if args.route_cache_lower and not args.npad_replay:
        parser.error("--route-cache-lower requires --npad-replay")
    if not args.npad_replay and (args.route_visible or args.route_video or args.prepared_cache or args.expected_compiler_id is not None
                                or args.route_allow_live_compile or args.route_gpu_timeline is not None):
        parser.error("timed route options require --npad-replay")
    if (args.build or args.host_executable) and args.check_route:
        parser.error("--check-route does not launch a host")
    if args.trial and not args.check_route:
        parser.error("--trial requires --check-route")
    if not (args.replay or args.check_route or args.npad_replay) and (args.source_run or args.reference_images or args.load_after_pause is not None):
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
    if args.route_cache_lower and args.mounted_route_cache is None:
        from diagnostics._shader_overlay import route_cache

        try:
            return route_cache(args.route_cache_lower, args.prepared_cache, check=args.route_cache_check)
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
            parser.exit(2, f"Route cache incomplete: {error}\n")
    if subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "host"],
                      stdout=subprocess.DEVNULL).returncode == 0:
        parser.error("another host is already running")
    label = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/gamepad-routes" / (f"{label}-replay" if args.replay or args.npad_replay else label)
    if args.replay or args.npad_replay:
        try:
            return timed_npad(args, out) if args.npad_replay else replay(args, out)
        except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
            parser.exit(2, f"Replay incomplete: {error}\n")
    import evdev

    clock = PublicationClock(out / NPAD_FILENAME)
    run_failure = None
    with closing(evdev.InputDevice(device_path(args.device))) as pad:
        out.mkdir(mode=0o700, parents=True)
        try:
            profile = manual_profile(out)
        except (OSError, RuntimeError) as error:
            parser.exit(2, f"Cannot freeze the starting profile: {error}\n")
        print(f"Starting {pad.name} recording: {out}. Wait for the guest publication check.", flush=True)
        with (out / "xbox.evemu").open("xb") as events, (out / "pauses.jsonl").open("x") as log:
            raw = subprocess.Popen(["stdbuf", "-oL", "evemu-record", pad.path], stdout=events)
            try:
                code = record(args, pad, out, raw, log, clock, profile)
            except (OSError, RuntimeError, ValueError, KeyError) as error:
                code, run_failure = 2, str(error)
                print(f"Recording stopped: {error}", file=sys.stderr, flush=True)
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
    clock.observe(finished=True)
    try:
        run = Path((out / "owned-run.txt").read_text().strip())
        diagnostics = (run / "game.err").read_text(errors="replace")
        if "ZELDA_NPAD_PUBLICATION: capture stopped:" in diagnostics:
            clock.failure = "host reported a guest publication capture I/O failure"
        if clock.failure is None:
            pause_publications(out)
    except (OSError, ValueError, KeyError) as error:
        run_failure = run_failure or str(error)
    publication = clock.report()
    ready = (not run_failure and raw_evidence["status"] == "timed" and publication["status"] == "verified")
    report = dict(raw_timed_evidence=raw_evidence, guest_publication=publication, run_failure=run_failure,
                  replay_delivery=dict(status="not-tested"), checkpoints=dict(status="unverified"),
                  recording_readiness="verified" if ready else "failed", replay_readiness="unverified")
    path = out / "route-readiness.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(f"Recording preserved: raw {raw_evidence['status']}; guest publication {publication['status']}; "
          f"replay unqualified. {path}", file=sys.stderr, flush=True)
    return code or (0 if ready else 2)


if __name__ == "__main__":
    sys.exit(main())
