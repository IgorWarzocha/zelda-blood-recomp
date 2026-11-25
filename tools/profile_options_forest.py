#!/usr/bin/env python3
"""Capture Options, black Load and candidate forest in one private game process."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import time

from profile_causal import launch
from profile_options import InputRoute, live_input
from profile_recording import Recording, export_recordings
from profile_phase_receipt import SUMMARY, receipts


class Capture:
    def __init__(self, live, probe, run, pid, runner):
        self.route = InputRoute(live, run, pid, runner)
        self.run, self.probe, self.pid = run, probe, pid
        self.manifest = json.loads((run / "run.json").read_text())
        self.private = run / "cpu-profile-private"
        self.private.mkdir(mode=0o700)
        self.visual = run / "phase-visual-private"
        self.visual.mkdir(mode=0o700)
        self.trigger = run / "frame-causal-now"
        self.state = dict(clock="CLOCK_MONOTONIC", host_pid=pid, status="starting",
                          identity={key: self.manifest[key] for key in
                                    ("revision", "dirty", "executable", "native_code", "flags", "display")},
                          controller_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                          perf={}, checkpoints={}, phases={})
        self.perf = Recording(self.private, "perf", ["-p", str(pid), "-e", "cpu-clock:u", "-F", "199",
                               "--call-graph", "dwarf,4096", "--user-callchains"],
                              self.state["perf"], self.save, privileged=False)

    def save(self):
        pending = self.run / ".phased-route.pending"
        pending.write_text(json.dumps(self.state, indent=2) + "\n")
        pending.replace(self.run / "phased-route.json")

    def verify(self):
        m = self.manifest
        flags = m["flags"]
        if (m["display"] != "gamescope-headless" or m["mode"] != "performance"
                or m["live_input"] != str(self.route.live) or m["input_pulses"] is not None
                or m.get("frame_capture") is not None or m["gpu_metadata_audit"]
                or flags.get("ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER") != "1"
                or flags.get("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS") != "120"
                or flags.get("ZELDA_GPU_OPERATION_PROFILE_CAUSAL") != "1"
                or m["seconds"] < 165):
            raise RuntimeError("need private native performance runner, 120s whole-on-trigger, >=165s run, causal GPU profile, and no other input/capture owner")
        proc = Path(f"/proc/{self.pid}")
        env = (proc / "environ").read_bytes().split(b"\0")
        if (proc.stat().st_uid != os.getuid()
                or f"DKB_LIVE_INPUT={self.route.live}".encode() not in env
                or f"ZELDA_NVN_PROBE_PHASE_FILE={self.probe}".encode() not in env):
            raise RuntimeError("runner did not pass the owned input and probe paths to the host")
        with (proc / "exe").open("rb") as executable:
            if hashlib.file_digest(executable, "sha256").hexdigest() != m["executable"]["sha256"]:
                raise RuntimeError("live host does not match run executable")
        if self.trigger.exists() or (self.run / "frame-causal.tsv").exists():
            raise RuntimeError("capture already triggered")

    def wait(self, seconds):
        if not self.route.wait(seconds):
            raise RuntimeError("game ended before the route completed")

    def press(self, buttons, **timing):
        for button in buttons:
            if not self.route.press(button, **timing):
                raise RuntimeError(f"game ended while delivering {button}")

    def phase(self, name, generation):
        phase = self.state["phases"][name] = dict(generation=generation,
                                                 request_ns=time.monotonic_ns())
        pending = self.probe.with_suffix(".pending")
        pending.write_text(f"{generation}\n")
        pending.replace(self.probe)
        self.save()
        return phase

    def observations(self):
        path = self.run / "visual-samples.jsonl"
        if not path.exists():
            return
        for line in path.read_text().splitlines(keepends=True):
            if not line.endswith("\n"):
                continue
            sample = json.loads(line)
            metadata = (self.run / sample["image"]).with_suffix(".json")
            try:
                row = json.loads(metadata.read_text())
            except (FileNotFoundError, json.JSONDecodeError):
                continue  # Pixels are logged before window-capture receipt publication.
            source = row["capture_source"]
            if source.get("exit_code") == 0 and row["window"].get("pid") == self.pid:
                yield dict(sample, requested=row.get("requested", False),
                           start_ns=int(source["started"]["monotonic_ns_bounds"][0]),
                           end_ns=int(source["finished"]["monotonic_ns_bounds"][1]))

    def retain(self, row, name):
        path = self.visual / f"{name}{Path(row['image']).suffix}"
        shutil.copyfile(self.run / row["image"], path)
        return dict(row, private_image=str(path.relative_to(self.run)))

    def snapshot(self, name):
        after = time.monotonic_ns()
        (self.run / "window-capture-now").touch(exist_ok=False)
        deadline = time.monotonic() + 7
        while time.monotonic() < deadline:
            for row in self.observations():
                if row["requested"] and row["start_ns"] >= after:
                    row = self.retain(row, name)
                    self.state["checkpoints"][name] = row
                    self.save()
                    print(f"Phase checkpoint {name}: {self.run / row['private_image']}", flush=True)
                    return row
            self.wait(.1)
        raise RuntimeError(f"no owned window receipt for {name}")

    def route_scenes(self):
        self.state["first_present_observed_ns"] = self.route.first_present()
        self.wait(30)
        self.press(("Down", "Down", "A"))
        self.wait(8)
        start = self.snapshot("options-start")
        if start["classification"] != "nonblank":
            raise RuntimeError("Options route did not reach a nonblank checkpoint")
        self.perf.control("enable")
        opt = self.phase("options", 1)
        self.state["trigger_request_ns"] = time.monotonic_ns()
        self.trigger.touch(exist_ok=False)
        self.wait(4)
        stop = self.snapshot("options-end")
        opt.update(checkpoints=["options-start", "options-end"])
        if stop["classification"] != "nonblank":
            raise RuntimeError("Options end checkpoint is not nonblank")

        self.press(("B",), hold=.75)
        self.wait(4)
        if self.snapshot("title-after-b")["classification"] != "nonblank":
            raise RuntimeError("B did not return to a nonblank title candidate")
        # 161625 verified Options remains highlighted after B. Up twice
        # selects Continue; the measured three-pulse route proceeds to Load.
        self.press(("Up", "Up"))
        if self.snapshot("title-continue")["classification"] != "nonblank":
            raise RuntimeError("title selection became blank before Load inputs")
        for press in range(1, 4):
            self.press(("A",), hold=.4, rest=.8, press=press, route="load")
        edges = (json.loads(line) for line in (self.run / "menu-input-events.jsonl").read_text().splitlines())
        load_ns = next(edge["monotonic_ns"] for edge in edges if
                       edge.get("press") == 3 and edge["buttons"] == "A" and edge["host_pid"] == self.pid)
        self.state["load_input_ns"] = load_ns
        self.save()

        # Never call nonblank pixels a forest. This arms a candidate; scene
        # labels are accepted only after inspecting the retained checkpoints.
        self.snapshot("after-load")
        deadline = self.state["trigger_request_ns"] + 112_000_000_000
        black, seen = None, set()
        while time.monotonic_ns() < deadline:
            for row in self.observations():
                if row["start_ns"] < load_ns or row["image"] in seen:
                    continue
                seen.add(row["image"])
                if row["classification"] == "black" and (black is None or "transition" not in black):
                    if black is None:
                        black = self.phase("black-load", 2)
                        self.state["checkpoints"]["black-first"] = self.retain(row, "black-first")
                        black["screenshots"] = []
                    self.state["checkpoints"]["black-latest"] = self.retain(row, "black-latest")
                    black["screenshots"].append(row)
                    self.save()
                elif row["classification"] != "black" and black:
                    black.setdefault("transition", row)
                    if row["classification"] != "nonblank":
                        continue
                    after = self.snapshot("forest-start")
                    if after["classification"] != "nonblank":
                        continue
                    forest = self.phase("visible-forest", 3)
                    forest["first_candidate"] = row
                    self.wait(5)
                    self.snapshot("forest-end")
                    forest["checkpoints"] = ["forest-start", "forest-end"]
                    self.save()
                    return
            self.wait(.2)
        self.state["missed_window"] = ("visible-forest: no nonblank candidate after observed black"
                                       if black else "black-load and visible-forest: no black transition observed")

    def record(self):
        try:
            self.verify()
            self.perf.start()
            self.route_scenes()
            self.state["status"] = "route complete; inspect candidate checkpoints and offline overlap"
        except (OSError, RuntimeError, TimeoutError) as error:
            self.state.update(status="route failed", error=str(error))
            print(f"Phased capture failed: {error}", flush=True)
        finally:
            self.route.held("")
            try:
                if self.perf.process is not None and self.perf.process.poll() is None:
                    try:
                        self.perf.control("disable")
                    except (OSError, RuntimeError, TimeoutError) as error:
                        # A target exit can race the disable request. Preserve
                        # official export and classify the missing ACK later.
                        self.state["perf"]["disable_error"] = str(error)
            finally:
                self.perf.close()
                self.save()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", nargs=argparse.REMAINDER, help="direct run-game.py performance command")
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if (not any(Path(arg).name == "run-game.py" for arg in command)
            or not {"--frame-causal-manual", "--frame-causal-whole-on-trigger", "--private-display",
                    "--gpu-operation-causal-profile", "performance"} <= set(command)
            or any(arg.split("=")[0] == "--input-pulses" for arg in command)):
        parser.error("use the direct private performance runner with whole-on-trigger, causal GPU profile and no automatic inputs")
    if "--movie-only" not in command:
        command.append("--movie-only")
    with live_input() as live:
        probe = live.with_name("probe-phase")
        os.environ.update(DKB_LIVE_INPUT=str(live), ZELDA_NVN_PROBE_PHASE_FILE=str(probe))
        run, pid, runner = launch(command)
        capture = Capture(live, probe, run, pid, runner)
        capture.record()
        # Let the owned host drain its real queue and finish the one-shot TSV.
        code = runner.wait()
        export_recordings([capture.perf])
        capture.state["runner_returncode"] = code
        capture.save()
        receipt = receipts(run, capture.state)
    print(f"Phased run summary: {run / SUMMARY}", flush=True)
    return code or (2 if receipt["issues"] else 0)


if __name__ == "__main__":
    raise SystemExit(main())
