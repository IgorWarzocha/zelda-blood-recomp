"""Record a manual workspace-5 run and photograph the game once per neutral pause.

Launch via hc run --bg -- python3 tools/record-gamepad-route.py.
Requires python-evdev and evemu. --device selects an evdev gamepad if several
are connected. No automatic menu presses. Close the game to finish the take.

Review from the repository root:
  python3 -m tools.diagnostics.review_gamepad_route TAKE --contact-sheet
"""

import argparse
from contextlib import closing
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import time

import evdev

from diagnostics._gamepad_route import ABS, KEY, DEFAULT_PAUSE_SECONDS, Pauses, axis_active
import run_gamescope


ROOT = Path(__file__).resolve().parents[1]


def device_path(requested):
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


def host_for_take(out):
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


def record(args, pad, out, raw, log):
    axes = dict(pad.capabilities().get(ABS, []))
    pauses = Pauses(args.pause_seconds)
    now = time.monotonic()
    for code in pad.active_keys():
        pauses.event(now, KEY, code, True)
    for code, info in axes.items():
        pauses.event(now, ABS, code, axis_active(code, info.value, info))
    env = os.environ | {"DKB_INPUT_RECORD": str(out / "guest-input.txt")}
    for prefix in ("DKB_", "TOTK_"):
        for key in ("INPUT_SCRIPT", "LIVE_INPUT"):
            env.pop(prefix + key, None)
    command = [sys.executable, str(ROOT / "tools/run-game.py"), "performance",
               "--visible-gamescope", "--movie-only", "--cpu-limit", str(args.cpu_limit),
               "--seconds", str(args.seconds),
               "--observe-after-visual-failure-seconds", str(args.seconds)]
    game = subprocess.Popen(command, cwd=ROOT, env=env)
    index = 0
    try:
        with os.fdopen(os.pidfd_open(game.pid), "rb", buffering=0) as runner, \
             os.fdopen(os.pidfd_open(raw.pid), "rb", buffering=0) as recorder:
            while True:
                wait = None if pauses.due is None else max(0, pauses.due - time.monotonic())
                ready, _, _ = select.select([pad, runner, recorder], [], [], wait)
                if runner in ready:
                    return game.wait()
                if recorder in ready:
                    raise RuntimeError(f"Raw input recorder exited early: {raw.wait()}")
                if pad in ready:
                    for event in pad.read():
                        if event.type == KEY:
                            pauses.event(time.monotonic(), KEY, event.code, event.value != 0)
                        elif event.type == ABS and event.code in axes:
                            pauses.event(time.monotonic(), ABS, event.code,
                                         axis_active(event.code, event.value, axes[event.code]))
                if pauses.fire(time.monotonic()):
                    index += 1
                    photograph(out, index, log, args.pause_seconds)
    finally:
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", help="gamepad /dev/input/eventN or by-id event symlink")
    parser.add_argument("--seconds", type=int, default=1800, help="budget from first present")
    parser.add_argument("--pause-seconds", type=float, default=DEFAULT_PAUSE_SECONDS)
    parser.add_argument("--cpu-limit", type=int, default=99)
    args = parser.parse_args()
    if not 0 < args.pause_seconds < float("inf") or args.seconds < 1 or not 1 <= args.cpu_limit <= 100:
        parser.error("invalid pause, run duration or CPU limit")
    if subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "host"],
                      stdout=subprocess.DEVNULL).returncode == 0:
        parser.error("another host is already running")
    with closing(evdev.InputDevice(device_path(args.device))) as pad:
        out = ROOT / "build/gamepad-routes" / datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
        out.mkdir(mode=0o700, parents=True)
        print(f"Recording {pad.name}: {out}", flush=True)
        with (out / "xbox.evemu").open("xb") as events, (out / "pauses.jsonl").open("x") as log:
            raw = subprocess.Popen(["stdbuf", "-oL", "evemu-record", pad.path], stdout=events)
            try:
                return record(args, pad, out, raw, log)
            finally:
                if raw.poll() is None:
                    raw.terminate()
                raw.wait()


if __name__ == "__main__":
    sys.exit(main())
