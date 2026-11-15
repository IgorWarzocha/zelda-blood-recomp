"""Native loading-window lifetime, independent of the frozen offline producer."""
import json
import os
from pathlib import Path
import signal
import subprocess
import time

from offline_preparation_progress import Progress
from server_preparation import Cancelled
from server_preparation_transport import atomic_text


def identity(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    except FileNotFoundError:
        return None


class Controller:
    def __init__(self, run, pid=None):
        self.run = Path(run)
        record = self.run / "controller.json"
        self.pid = pid
        if pid is None and record.exists():
            data = json.loads(record.read_text())
            self.pid = data["pid"]
            if identity(self.pid) != data["start"]:
                self.pid = None
        self.start = identity(self.pid) if self.pid else None
        self.sent = False
        self.children = {}
        if pid is not None:
            args = Path(f"/proc/{pid}/cmdline").read_bytes().decode().split("\0")
            if not any(Path(arg).name == "prepare-shaders-offline.py" for arg in args):
                raise ValueError("attachment controller is not the offline preparation command")
            output = Path(args[args.index("--out") + 1])
            if not output.is_absolute():
                output = Path(f"/proc/{pid}/cwd").resolve() / output
            if output.resolve() != self.run.resolve():
                raise ValueError("attachment controller owns a different output directory")

    def poll(self):
        marker = self.run / "shader-server/cancelled"
        if marker.exists() and not self.sent and not (self.run / "result.json").exists():
            if self.pid and identity(self.pid) == self.start:
                # SIGINT is the existing controller's supported cleanup path.
                # The frozen pre-GUI controller did not exit its poll loop on stop.
                pending = [self.pid]
                while pending:
                    pid = pending.pop()
                    try:
                        children = Path(f"/proc/{pid}/task/{pid}/children").read_text().split()
                        pending.extend(map(int, children))
                        command = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0]
                        if Path(os.fsdecode(command)).name == "ssh":
                            self.children[pid] = identity(pid)
                    except FileNotFoundError:
                        pass
                os.kill(self.pid, signal.SIGINT)
                self.sent = True
        if not self.sent or identity(self.pid) == self.start:
            return False
        result = self.run / "result.json"
        if not result.exists() or (self.run / "shader-server/failed.txt").exists():
            return False
        try:
            data = json.loads(result.read_text())
        except json.JSONDecodeError:
            return False
        # Compatibility with the active pre-GUI controller: its result is written
        # after Session.__exit__ and cleanup errors are persisted in failed.txt.
        return (data.get("error") == "KeyboardInterrupt"
                and all(identity(pid) != start for pid, start in self.children.items()))


class Window:
    def __init__(self, run, executable, headless=False):
        self.run = Path(run)
        self.executable = executable
        self.headless = headless
        self.progress = Progress(run)
        self.process = None
        self.logs = []

    def start(self):
        try:
            self._start()
        except BaseException:
            self.close()
            raise

    def _start(self):
        self.progress.update()
        if (self.run / "shader-server/cancelled").exists():
            raise Cancelled()
        if self.headless:
            return
        marker = self.run / "ui-ready"
        marker.unlink(missing_ok=True)
        self.logs = [(self.run / name).open("ab", buffering=0) for name in ("ui.out", "ui.err")]
        self.process = subprocess.Popen([str(self.executable), "--preparation-ui", str(self.run)],
                                        stdout=self.logs[0], stderr=self.logs[1], start_new_session=True)
        deadline = time.monotonic() + 15
        while not marker.exists():
            self.check()
            if time.monotonic() >= deadline:
                raise RuntimeError("shader preparation window did not become visible; see ui.err")
            time.sleep(0.05)

    def check(self):
        if (self.run / "shader-server/cancelled").exists():
            raise Cancelled()
        if self.process and self.process.poll() is not None:
            raise RuntimeError("shader preparation window exited early; see ui.err")
        self.progress.update()

    def wait(self, controller=None):
        if self.headless and controller is None:
            return
        while True:
            released = controller.poll() if controller else False
            result = self.progress.update(legacy_released=released)
            status = result.get("status") if result is not None else None
            completed = bool(result and result.get("producer_completed")
                             and result.get("lease_released"))
            if status == "failed" or (completed and status in ("coverage-incomplete", "whole-title-ready")):
                self.close()
                return result
            if (self.headless or self.process is None) and (result is not None or released):
                return result
            if self.process and self.process.poll() is not None:
                return
            time.sleep(0.1)

    def close(self):
        if self.process and self.process.poll() is None:
            # SDL converts TERM into cancellation. The PID-specific marker is
            # graceful detach; KILL also supports older native windows without
            # executing their user-close handler. Neither touches the producer.
            marker = self.run / f"ui-detach-{self.process.pid}"
            try:
                atomic_text(marker, "detach\n")
                try:
                    self.process.wait(timeout=0.5)
                except subprocess.TimeoutExpired:
                    pass
            finally:
                if self.process.poll() is None:
                    self.process.kill()
                    self.process.wait()
                marker.unlink(missing_ok=True)
        self.process = None
        for log in self.logs:
            log.close()
        self.logs = []


def register(run):
    atomic_text(Path(run) / "controller.json", json.dumps(
        dict(pid=os.getpid(), start=identity(os.getpid()))) + "\n")
