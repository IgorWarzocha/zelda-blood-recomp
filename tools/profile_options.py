#!/usr/bin/env python3
"""Drive the observed title-to-Options route during one real-game profile."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import time
import uuid

from profile_causal import launch


class InputRoute:
    def __init__(self, live, run, pid, controller):
        self.live, self.run, self.pid, self.controller = live, run, pid, controller

    def alive(self):
        return self.controller.poll() is None and not (self.run / "result.json").exists()

    def held(self, button, **receipt):
        pending = self.live.with_suffix(".pending")
        pending.write_text(button + "\n")
        pending.replace(self.live)
        with (self.run / "menu-input-events.jsonl").open("a") as stream:
            stream.write(json.dumps(dict(monotonic_ns=time.monotonic_ns(), host_pid=self.pid,
                                         buttons=button, **receipt)) + "\n")

    def wait(self, seconds):
        until = time.monotonic() + seconds
        while (remaining := until - time.monotonic()) > 0:
            if not self.alive():
                return False
            time.sleep(min(.05, remaining))
        return self.alive()

    def press(self, button, hold=.18, rest=.5, **receipt):
        self.held(button, **receipt)
        active = self.wait(hold)
        self.held("", **receipt)
        return active and self.wait(rest)

    def first_present(self):
        manifest = json.loads((self.run / "run.json").read_text())
        deadline = time.monotonic() + manifest["preparation_seconds"]
        checkpoints = self.run / "checkpoints.jsonl"
        while time.monotonic() < deadline and self.alive():
            if checkpoints.exists() and '"stage": "first-guest-present"' in checkpoints.read_text():
                return time.monotonic_ns()
            self.wait(.05)
        raise RuntimeError("game ended or first display was not observed")


@contextmanager
def live_input():
    directory = Path(__file__).resolve().parents[1] / "build/input-routes" / uuid.uuid4().hex
    directory.mkdir(parents=True)
    path = directory / "input"
    path.write_text("\n")
    try:
        yield path
    finally:
        path.write_text("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--title-after-present", type=float, default=30,
                        help="observed title readiness offset, not a readiness assertion")
    route = parser.add_mutually_exclusive_group()
    route.add_argument("--continue-after-return", action="store_true",
                       help="after Options, select Continue and leave save selection to live input")
    route.add_argument("--hold-options", action="store_true",
                       help="release input after Options settles and wait for the runner; scene needs verification")
    parser.add_argument("--causal-after-options", type=float,
                        help="trigger built-in capture during Options settling; scene needs verification")
    parser.add_argument("command", nargs=argparse.REMAINDER,
                        help="profile_causal.py command including its --launch runner")
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command or args.title_after_present < 0:
        parser.error("provide a profiler command and nonnegative title offset")
    if any(arg.split("=")[0] == "--input-pulses" for arg in command):
        parser.error("Options route owns input; do not request automatic pulses")
    if "--movie-only" not in command:
        command.append("--movie-only")
    delay = args.causal_after_options
    if delay is not None:
        if not math.isfinite(delay) or not 0 <= delay <= 8:
            parser.error("causal offset must be finite and within the existing eight-second settle")
        if ("--frame-causal-manual" not in command
                or not any(Path(arg).name == "run-game.py" for arg in command)
                or any(Path(arg).name in {"profile_causal.py", "profile_owned.py"}
                       or arg.startswith("--cpu-profile")
                       or (arg.startswith("--frame-causal") and arg != "--frame-causal-manual")
                       for arg in command)):
            parser.error("route trigger requires a direct manual runner without another capture owner")
    with live_input() as live:
        os.environ["DKB_LIVE_INPUT"] = str(live)
        run, pid, controller = launch(command)
        driver = InputRoute(live, run, pid, controller)
        held, wait, press = driver.held, driver.wait, driver.press
        (run / "menu-route.json").write_text(json.dumps(dict(
            live_input=str(live), host_pid=pid, controller_pid=controller.pid,
            continue_after_return=args.continue_after_return, hold_options=args.hold_options,
            boundary="Input delivery only; inspect actual scene before further input."), indent=2))

        def settle_options():
            started_ns = time.monotonic_ns()
            if delay is None:
                return wait(8)
            if not wait(delay):
                return False
            trigger = run / "frame-causal-now"
            if trigger.exists() or (run / "frame-causal.tsv").exists():
                raise RuntimeError("route capture is single-use; trigger or trace already exists")
            trigger.touch(exist_ok=False)
            (run / "options-causal-trigger.json").write_text(json.dumps(dict(
                monotonic_ns=time.monotonic_ns(), settle_started_ns=started_ns,
                settle_offset_seconds=delay, host_pid=pid, scene_intent="Options",
                scene_verified=False, cpu_stack_join=False, timing_acceptance=False,
                controller_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                binary_identity_source="run.json"), indent=2))
            return wait(max(0, 8 - (time.monotonic_ns() - started_ns) / 1e9))

        try:
            # The route was observed on this game's title: Continue, New Game,
            # Options. Never send another accept after entering that selection.
            driver.first_present()
            if wait(args.title_after_present):
                for button in ("Down", "Down", "A"):
                    if not press(button):
                        break
                else:
                    if settle_options():
                        if args.hold_options:
                            held("")
                            (run / "options-hold.json").write_text(json.dumps(dict(
                                host_pid=pid, controller_pid=controller.pid,
                                monotonic_ns=time.monotonic_ns(), scene_intent="Options",
                                scene_verified=False,
                                boundary="Input released; owner must inspect the actual scene."), indent=2))
                            return controller.wait()
                        for button in ("Down", "Down", "Up", "Up"):
                            if not press(button, hold=.75):
                                break
                        else:
                            if wait(5):
                                # Live-file input is refreshed every sixth HID
                                # poll. A title-rate pulse can vanish entirely
                                # between those reads in the slow Options scene.
                                if press("B", hold=.75) and args.continue_after_return and wait(4):
                                    for button in ("Up", "Up", "A"):
                                        if not press(button, hold=.4):
                                            break
            held("")
            return controller.wait()
        finally:
            held("")


if __name__ == "__main__":
    raise SystemExit(main())
