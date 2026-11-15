#!/usr/bin/env python3
"""Guarded, silent VAAPI recording of the exact visible game-window region."""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import threading
import time


def query(name):
    reply = subprocess.run(["hyprctl", "-j", name], check=True, capture_output=True,
                           text=True, timeout=0.5)
    return json.loads(reply.stdout)


def identity(pid):
    return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]


def overlap(a, b):
    return (a[0] < b[0] + b[2] and b[0] < a[0] + a[2]
            and a[1] < b[1] + b[3] and b[1] < a[1] + a[3])


class Video:
    """start() is asynchronous; close() must precede stopping the game.

    Region capture cannot atomically exclude desktop pixels on an unexpected
    compositor/window change. Never publish such a recording: discard the whole
    temporary clip on any guard failure, including during encoder shutdown.
    """
    def __init__(self, run, pid, stop_at=None):
        self.run, self.pid, self.stop_at = Path(run), pid, stop_at
        self.metadata = self.run / "game-window-recording.json"
        self.output = self.run / "game-window.mp4"
        self.private = self.run / "video-private"
        self.partial = self.private / "game-window.partial.mp4"
        self.process = None
        self.thread = None
        self.stop = threading.Event()
        self.evidence = dict(pid=pid, status="not_started", audio=False,
                             capture="composited_game_window_region",
                             unsafe_clip_policy="discard_entire_clip",
                             atomic_window_isolation=False, timing_acceptance=False,
                             clock="CLOCK_MONOTONIC", poll_seconds=0.1)

    def save(self):
        pending = self.metadata.with_suffix(".json.pending")
        pending.write_text(json.dumps(self.evidence, indent=2) + "\n")
        pending.chmod(0o600)
        pending.replace(self.metadata)

    def start(self):
        if self.thread is not None or self.metadata.exists() or self.output.exists():
            raise RuntimeError("video recording already attempted; refusing overwrite")
        self.private.mkdir(mode=0o700, exist_ok=False)
        self.evidence.update(status="waiting_for_visible_game", requested_ns=time.monotonic_ns())
        self.save()
        try:
            self.host_identity = identity(self.pid)
            if Path(f"/proc/{self.pid}/exe").resolve().name != "host":
                raise RuntimeError("video PID is not the actual game host")
            manifest = json.loads((self.run / "run.json").read_text())
            trigger = manifest.get("flags", {}).get("ZELDA_FRAME_CAUSAL_TRIGGER")
            if trigger and f"ZELDA_FRAME_CAUSAL_TRIGGER={trigger}".encode() not in Path(
                    f"/proc/{self.pid}/environ").read_bytes().split(b"\0"):
                raise RuntimeError("video PID does not own this run's causal trigger")
            self.seconds = manifest["seconds"]
        except BaseException as error:
            self.evidence.update(status="failed", error=str(error))
            self.save()
            raise
        self.thread = threading.Thread(target=self.record, name="game-window-video")
        self.thread.start()
        return self

    def snapshot(self):
        if identity(self.pid) != self.host_identity:
            raise RuntimeError("game process exited or changed identity")
        clients = query("clients")
        games = [w for w in clients if w.get("pid") == self.pid
                 and w.get("class") == "zelda-rust-recomp" and w.get("mapped")]
        if len(games) != 1:
            raise RuntimeError("exact game window is not uniquely mapped")
        game = games[0]
        if game.get("hidden") or game.get("pinned"):
            raise RuntimeError("game window is hidden or pinned")
        monitors = [m for m in query("monitors") if m["id"] == game["monitor"]]
        if len(monitors) != 1:
            raise RuntimeError("game monitor is unavailable")
        monitor = monitors[0]
        if (monitor.get("disabled") or not monitor.get("dpmsStatus")
                or monitor["activeWorkspace"]["id"] != game["workspace"]["id"]):
            raise RuntimeError("game workspace is not visible")
        if monitor["scale"] != 1 or monitor["transform"] != 0:
            raise RuntimeError("capture requires an unscaled, unrotated monitor")
        if query("activewindow").get("address") != game["address"]:
            raise RuntimeError("game window is not foreground")
        geometry = [*game["at"], *game["size"]]
        x, y, width, height = geometry
        if (width <= 0 or height <= 0 or width % 2 or height % 2
                or x < monitor["x"] or y < monitor["y"]
                or x + width > monitor["x"] + monitor["width"]
                or y + height > monitor["y"] + monitor["height"]):
            raise RuntimeError("game capture rectangle is clipped or not encoder-aligned")
        for other in clients:
            if (other["address"] == game["address"] or not other.get("mapped")
                    or other.get("hidden") or other["workspace"]["id"] != game["workspace"]["id"]):
                continue
            if (not game.get("fullscreen") or other.get("floating")) and overlap(
                    geometry, [*other["at"], *other["size"]]):
                raise RuntimeError("another client overlaps the game capture region")
        return dict(address=game["address"], geometry=geometry, monitor=monitor["name"],
                    workspace=game["workspace"]["id"])

    def update_deadline(self):
        if self.stop_at is not None:
            return
        checkpoints = self.run / "checkpoints.jsonl"
        if checkpoints.exists():
            for line in checkpoints.read_text().splitlines():
                try:
                    checkpoint = json.loads(line)
                except json.JSONDecodeError:
                    continue  # The runner may be appending the final line.
                if checkpoint.get("stage") == "first-guest-present":
                    self.stop_at = time.monotonic() + max(0, self.seconds - 0.5)
                    self.evidence["stop_at_monotonic"] = self.stop_at
                    self.evidence["deadline_basis"] = "first_present_checkpoint_observed_minus_0.5s"
                    return

    def record(self):
        safe = False
        log = None
        try:
            deadline = time.monotonic() + 60
            while not self.stop.is_set():
                self.update_deadline()
                try:
                    window = self.snapshot()
                    break
                except RuntimeError as error:
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f"no safely visible game window: {error}") from error
                self.stop.wait(0.1)
            else:
                self.evidence["status"] = "closed_without_recording"
                return
            self.evidence["window"] = window
            x, y, width, height = window["geometry"]
            command = ["wf-recorder", "-g", f"{x},{y} {width}x{height}",
                       "-c", "h264_vaapi", "-d", "/dev/dri/renderD128",
                       "-F", "scale_vaapi=format=nv12", "-p", "qp=26", "-b", "0",
                       "-f", str(self.partial)]
            self.evidence.update(command=command, start_ns=time.monotonic_ns(), status="recording")
            self.evidence["encoder_log"] = str(self.private / "wf-recorder.log")
            log = Path(self.evidence["encoder_log"]).open("xb")
            self.process = subprocess.Popen(command, stdout=log, stderr=log,
                                            start_new_session=True, umask=0o077)
            self.save()
            while True:
                if self.snapshot() != window:
                    raise RuntimeError("game window moved, resized or changed workspace/monitor")
                if self.process.poll() is not None:
                    raise RuntimeError(f"VAAPI recorder exited early ({self.process.returncode}); see wf-recorder.log")
                self.update_deadline()
                if self.stop.is_set() or (self.stop_at is not None and time.monotonic() >= self.stop_at):
                    self.evidence["stop_reason"] = "controller_close" if self.stop.is_set() else "budget_margin"
                    break
                self.stop.wait(0.1)
            self.evidence["stop_requested_ns"] = time.monotonic_ns()
            self.process.send_signal(signal.SIGINT)
            deadline = time.monotonic() + 5
            while self.process.poll() is None:
                if self.snapshot() != window:
                    raise RuntimeError("game window changed during encoder shutdown")
                if time.monotonic() >= deadline:
                    raise RuntimeError("recorder did not stop within five seconds")
                time.sleep(0.02)
            if self.process.returncode != 0 or not self.partial.exists() or not self.partial.stat().st_size:
                raise RuntimeError(f"VAAPI recording failed ({self.process.returncode}); see wf-recorder.log")
            if self.snapshot() != window:
                raise RuntimeError("game window changed before recording finalization")
            self.partial.replace(self.output)
            self.output.chmod(0o600)
            safe = True
            self.evidence.update(status="recorded", output=str(self.output),
                                 bytes=self.output.stat().st_size, stop_ns=time.monotonic_ns())
        except BaseException as error:
            self.evidence.update(status="failed", error=str(error))
        finally:
            if self.process is not None and self.process.poll() is None:
                self.process.kill()
                self.process.wait()
            if log:
                log.close()
            if not safe:
                self.partial.unlink(missing_ok=True)
            self.evidence["closed_ns"] = time.monotonic_ns()
            self.save()

    def poll(self):
        return dict(self.evidence)

    def close(self):
        self.stop.set()
        if self.thread is not None:
            self.thread.join()
        return self.poll()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("pid", type=int)
    args = parser.parse_args()
    video = Video(args.run, args.pid).start()
    try:
        while video.thread.is_alive():
            time.sleep(0.1)
    except KeyboardInterrupt:
        pass
    finally:
        result = video.close()
    print(json.dumps(result, indent=2))
    return 0 if result["status"] == "recorded" else 1


if __name__ == "__main__":
    raise SystemExit(main())
