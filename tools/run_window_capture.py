"""Sparse visual checks of the owned game window, with bounded PNG retention."""
import json
import subprocess

import run_window
import run_gamescope


class WindowCapture:
    def __init__(self, out, gamescope_backend=None):
        self.out = out
        self.gamescope_backend = gamescope_backend
        self.request = out / "window-capture-now"
        self.last_at = None
        self.latest = None
        self.manual = None

    def observe(self, pid, elapsed, gate, stderr, memory_snapshot):
        if pid is None:
            return None
        # Startup readiness comes from logs. Wait for a guest present before
        # asking the compositor for pixels, then sample long transitions sparsely.
        requested = self.request.exists()
        # Leave headroom under VisualGate's ten-second missing-evidence limit.
        interval = 8 if "video-nonblank-observed" in gate.seen else 4
        if not requested and (gate.present_at is None or
                              self.last_at is not None and elapsed < self.last_at + interval):
            return None
        if self.gamescope_backend:
            try:
                window = run_gamescope.display(pid)
            except (OSError, ValueError) as error:
                gate.fail(elapsed, f"private display unavailable: {error}")
                return None
            compositor = dict(backend=self.gamescope_backend, physical_scanout=False, refresh_hz=75)
        else:
            window, source = run_window.owned_window(pid)
            if window is not None:
                compositor = run_window.observe(window, source)
        if window is None:
            return None
        self.last_at = elapsed
        self.request.unlink(missing_ok=True)
        mark = int(elapsed)
        # A manual request can follow a periodic sample within the same second.
        while (self.out / f"window-{mark}.json").exists():
            mark += 1
        path = self.out / f"window-{mark}.png"
        capture_source = dict(started=run_window.timestamp())
        try:
            if self.gamescope_backend:
                code = run_gamescope.capture(window, path, stderr)
            else:
                code = subprocess.run(["grim", "-T", str(window["stableId"]), str(path)],
                                      stdout=subprocess.DEVNULL, stderr=stderr, timeout=4).returncode
            capture_source.update(finished=run_window.timestamp(), exit_code=code)
            if code == 0:
                gate.inspect(path, elapsed)
                self.retain(path, gate, requested)
            else:
                path.unlink(missing_ok=True)
        except subprocess.TimeoutExpired:
            path.unlink(missing_ok=True)
            capture_source.update(finished=run_window.timestamp(), failure="capture-timeout")
            gate.fail(elapsed, "game-window capture timed out")
        memory = memory_snapshot(pid)
        (self.out / f"window-{mark}.json").write_text(json.dumps(
            dict(elapsed=elapsed, requested=requested, window=window, memory=memory,
                 compositor=compositor, capture_source=capture_source, scope="exact game only"), indent=2))
        return memory

    def retain(self, path, gate, requested):
        # Keep checkpoint and failure evidence at its original name. Ordinary
        # sampling retains the latest screenshot and latest manual request.
        evidence = {event.get("image") for event in gate.events}
        expired = {self.latest}
        if requested:
            expired.add(self.manual)
            self.manual = path
        self.latest = path
        for previous in expired - {None, self.latest, self.manual}:
            if previous.name not in evidence:
                previous.unlink(missing_ok=True)
