import json
import shutil
import subprocess
import threading
import time
from contextlib import nullcontext
from pathlib import Path

import run_gamescope
import run_window


def _find_trigger(gate, prefer_gameplay=True):
    if gate is None:
        return None, None
    for event in gate.events:
        if event.get("stage") == "post-input-visual-return":
            return "post-input-visual-return", float(event["elapsed"])
    if not prefer_gameplay and gate.present_at is not None:
        return "first-guest-present", float(gate.present_at)
    return None, None


class VideoCapture:
    def __init__(self, out, duration_seconds, delay_seconds=5.0, fps=15,
                 prefer_gameplay=True, gamescope_backend=None, capture_lock=None):
        self.out = Path(out)
        self.duration_seconds = float(duration_seconds)
        self.delay_seconds = float(delay_seconds)
        self.fps = max(1, int(fps))
        self.prefer_gameplay = prefer_gameplay
        self.gamescope_backend = gamescope_backend
        self.capture_lock = capture_lock
        self.frames_dir = self.out / ".video-frames"
        self.video_path = self.out / "gameplay.mp4"
        self.meta_path = self.out / "video-capture.json"
        self._stop = threading.Event()
        self._thread = None
        self._frames = []
        self.started = False
        self.encoded = False
        self.trigger_stage = None
        self.trigger_at = None
        self.start_at = None
        self.error = None

    def observe(self, pid, elapsed, gate, stderr):
        if self.started or pid is None:
            return
        stage, trigger_at = _find_trigger(gate, self.prefer_gameplay)
        if trigger_at is None or elapsed < trigger_at + self.delay_seconds:
            return
        if self.gamescope_backend:
            try:
                window = run_gamescope.display(pid)
            except (OSError, ValueError):
                return
        else:
            window, _ = run_window.owned_window(pid)
            if not window:
                return
        self.frames_dir.mkdir(parents=True, exist_ok=True)
        self.started = True
        self.trigger_stage = stage
        self.trigger_at = trigger_at
        self.start_at = elapsed
        self._thread = threading.Thread(
            target=self._run,
            args=(window, stderr),
            name="video-capture",
            daemon=True,
        )
        self._thread.start()

    def _capture_frame(self, window, path, stderr):
        lock = self.capture_lock if self.capture_lock is not None else nullcontext()
        try:
            with lock:
                if self.gamescope_backend:
                    code = run_gamescope.capture(window, path, stderr)
                else:
                    code = subprocess.run(
                        ["grim", "-T", str(window["stableId"]), str(path)],
                        stdout=subprocess.DEVNULL,
                        stderr=stderr,
                        timeout=4,
                    ).returncode
        except (OSError, subprocess.TimeoutExpired):
            return False
        return code == 0 and path.is_file() and path.stat().st_size > 0

    def _run(self, window, stderr):
        t0 = time.monotonic()
        deadline = t0 + self.duration_seconds
        period = 1.0 / self.fps
        next_target = t0
        index = 0
        while not self._stop.is_set():
            now = time.monotonic()
            if now >= deadline:
                break
            if now < next_target:
                if self._stop.wait(next_target - now):
                    break
                if time.monotonic() >= deadline:
                    break
            frame_path = self.frames_dir / f"frame-{index:05d}.png"
            if self._capture_frame(window, frame_path, stderr):
                captured_at = time.monotonic()
                self._frames.append((frame_path, captured_at))
                index += 1
                next_target = max(next_target + period, captured_at)
            else:
                frame_path.unlink(missing_ok=True)
                if self._stop.wait(0.05):
                    break
                next_target = time.monotonic()

    def stop(self):
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=5)

    def encode(self):
        self.stop()
        span = 0.0
        if len(self._frames) >= 2:
            span = max(0.0, self._frames[-1][1] - self._frames[0][1])
            ffconcat = self.frames_dir / "frames.ffconcat"
            avg_dur = max(0.02, span / (len(self._frames) - 1))
            lines = ["ffconcat version 1.0\n"]
            for i, (path, ts) in enumerate(self._frames):
                dur = max(0.02, self._frames[i + 1][1] - ts) if i + 1 < len(self._frames) else avg_dur
                lines.append(f"file '{path.name}'\n")
                lines.append(f"duration {dur:.4f}\n")
            lines.append(f"file '{self._frames[-1][0].name}'\n")
            ffconcat.write_text("".join(lines))
            proc = subprocess.run(
                [
                    "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "concat", "-safe", "0", "-i", str(ffconcat),
                    "-vf", "scale=1280:720:flags=lanczos",
                    "-c:v", "libx264", "-preset", "fast", "-crf", "22",
                    "-pix_fmt", "yuv420p", "-movflags", "+faststart",
                    str(self.video_path),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                timeout=120,
            )
            if proc.returncode == 0 and self.video_path.is_file() and self.video_path.stat().st_size > 0:
                self.encoded = True
            else:
                detail = (proc.stderr or "").strip()
                self.error = f"ffmpeg failed (exit {proc.returncode}): {detail}" if detail else f"ffmpeg failed (exit {proc.returncode})"
        elif self.started:
            self.error = f"only captured {len(self._frames)} frame(s)"
        else:
            self.error = "video capture did not trigger before launch ended"

        shutil.rmtree(self.frames_dir, ignore_errors=True)
        payload = {
            "started": self.started,
            "encoded": self.encoded,
            "video": str(self.video_path) if self.encoded else None,
            "trigger_stage": self.trigger_stage,
            "trigger_at_seconds": round(self.trigger_at, 3) if self.trigger_at is not None else None,
            "capture_start_seconds": round(self.start_at, 3) if self.start_at is not None else None,
            "delay_seconds": self.delay_seconds,
            "requested_duration_seconds": self.duration_seconds,
            "target_fps": self.fps,
            "frame_count": len(self._frames),
            "captured_span_seconds": round(span, 3),
            "effective_fps": round(len(self._frames) / span, 2) if span > 0 else None,
            "error": self.error,
        }
        self.meta_path.write_text(json.dumps(payload, indent=2) + "\n")
        return self.video_path if self.encoded else None
