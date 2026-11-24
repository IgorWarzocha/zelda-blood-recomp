"""Retain exact game ownership and stop the host before its display/wait owners."""
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import time


def identity(pid):
    root = Path(f"/proc/{pid}")
    fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
    return dict(pid=pid, parent=int(fields[1]), start_ticks=int(fields[19]),
                executable=str((root / "exe").resolve()), pgid=os.getpgid(pid),
                session=os.getsid(pid))


def descendant(pid, parent):
    try:
        while pid > 1:
            if pid == parent:
                return True
            pid = identity(pid)["parent"]
    except (OSError, ValueError):
        pass
    return False


def matches(record, executable=True):
    try:
        current = identity(record["pid"])
        keys = ("start_ticks", "pgid", "executable") if executable else ("start_ticks", "pgid")
        return all(current[k] == record[k] for k in keys)
    except (OSError, ValueError):
        return False


def stop_owned(record, sig):
    if matches(record, executable=False) and descendant(record["pid"], os.getpid()):
        if record["pgid"] == os.getpgrp():
            raise RuntimeError("refusing to stop the controller's own process group")
        try:
            os.killpg(record["pgid"], sig)
        except ProcessLookupError:
            return False
        return True
    return False


def command(pid):
    return [os.fsdecode(part) for part in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0") if part]


def ancestry(pid, parent):
    records = []
    while pid > 1:
        record = identity(pid)
        records.append(record)
        if pid == parent:
            return records
        pid = record["parent"]
    raise ProcessLookupError("game no longer descends from its launcher")


class HostProcess:
    """Admit one exact host once; its pidfd remains valid after reparenting/exit."""

    def __init__(self, parent, argv, out):
        self.parent, self.argv, self.out = parent, list(argv), out
        self.executable = str(Path(argv[0]).resolve())
        self.fd, self.record = None, None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.fd is not None:
            os.close(self.fd)

    def alive(self):
        return self.fd is not None and not select.select([self.fd], [], [], 0)[0]

    def find(self):
        if self.record is not None:
            return self.record["pid"] if self.alive() else None
        # pgrep only nominates candidates; exact argv, executable and ancestry
        # admit the process. Never substitute another target after admission.
        result = subprocess.run(["pgrep", "-f", "^" + re.escape(self.argv[0]) + " "],
                                capture_output=True, text=True)
        candidates = []
        for value in result.stdout.split():
            try:
                pid = int(value)
                record = identity(pid)
                if (record["executable"] == self.executable and command(pid) == self.argv
                        and descendant(pid, self.parent)):
                    candidates.append(record)
            except (OSError, ValueError):
                continue
        if len(candidates) > 1:
            raise RuntimeError("multiple exact game processes under the owned launcher")
        if not candidates:
            return None
        record = candidates[0]
        fd = None
        try:
            fd = os.pidfd_open(record["pid"])
            chain = ancestry(record["pid"], self.parent)
            if (chain[0] != record or command(record["pid"]) != self.argv
                    or select.select([fd], [], [], 0)[0]):
                return None
            admitted = dict(record, argv=self.argv, ancestry=chain,
                            observed_monotonic_ns=time.monotonic_ns())
            self.fd, self.record, fd = fd, admitted, None
        except (OSError, ValueError):
            return None
        finally:
            if fd is not None:
                os.close(fd)
        (self.out / "host-process.json").write_text(json.dumps(admitted, indent=2))
        return record["pid"]

    def send(self, sig):
        if not self.alive():
            return False
        try:
            signal.pidfd_send_signal(self.fd, sig)
        except ProcessLookupError:
            return False
        return True


def wait_for_exit(proc, host, seconds):
    deadline = time.monotonic() + seconds
    while host.alive() or proc.poll() is None:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        time.sleep(min(0.05, remaining))
    return True


def stop_launch(proc, launcher, host, out, debugger=False):
    """Keep the wait owner/compositor alive while an ordinary host stops."""
    receipt = dict(launcher=launcher, debugger=debugger, events=[], escalated=False)
    def event(action, **fields):
        receipt["events"].append(dict(action=action, monotonic_ns=time.monotonic_ns(), **fields))

    def group_stop(sig):
        # Popen still owns this unreaped child, so its PID/group cannot be
        # recycled between the identity check and killpg. Exec is permitted.
        if proc.poll() is None and stop_owned(launcher, sig):
            event("launcher-group-signal", signal=signal.Signals(sig).name,
                  pid=launcher["pid"], pgid=launcher["pgid"])
            if sig == signal.SIGKILL:
                receipt["escalated"] = True

    try:
        if not debugger:
            # First admission needs the original unreaped launcher. An existing
            # pidfd remains owned even if the launcher has already exited.
            if proc.poll() is None:
                host.find()
            if host.record is not None:
                if host.send(signal.SIGTERM):
                    event("host-signal", signal="SIGTERM", pid=host.record["pid"])
                if not wait_for_exit(proc, host, 5) and host.alive():
                    if host.send(signal.SIGKILL):
                        receipt["escalated"] = True
                        event("host-signal", signal="SIGKILL", pid=host.record["pid"])
                    # Let the real parent reap/write the actual child status,
                    # including -SIGKILL, before touching the display group.
                    wait_for_exit(proc, host, 5)
        if proc.poll() is None:
            group_stop(signal.SIGTERM)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                group_stop(signal.SIGKILL)
                proc.wait(timeout=5)
    finally:
        receipt.update(host=host.record, host_exited=not host.alive() if host.record else None,
                       launcher_exit=proc.returncode, finished_monotonic_ns=time.monotonic_ns())
        (out / "runner-stop.json").write_text(json.dumps(receipt, indent=2))
    return receipt["escalated"]
