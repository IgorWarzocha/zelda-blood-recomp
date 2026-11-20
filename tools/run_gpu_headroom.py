"""Protect the desktop independently of window capture or guest progress."""
import os
from pathlib import Path
import select
import signal
import threading
import time

from run_memory import write_json


def headroom(device):
    total = int((device / "mem_info_vram_total").read_text())
    used = int((device / "mem_info_vram_used").read_text())
    if total <= 0 or used < 0:
        raise ValueError("invalid AMD VRAM counters")
    reserve = min(total // 4, max(2 << 30, total // 6))
    return dict(pci=device.name, total_bytes=total, used_bytes=used, reserve_bytes=reserve)


def exhausted(sample):
    return sample["used_bytes"] + sample["reserve_bytes"] >= sample["total_bytes"]


def adapters(pid):
    result = set()
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            if not os.readlink(fd).startswith("/dev/dri/"):
                continue
            dev = fd.stat().st_rdev
            device = (Path("/sys/dev/char") / f"{os.major(dev)}:{os.minor(dev)}" / "device").resolve()
            if (device / "mem_info_vram_total").is_file():
                result.add(device)
        except FileNotFoundError:
            continue
    return result


class Guard:
    def __init__(self, out, pid, verify):
        self.stop = threading.Event()
        self.thread = None
        self.fd = os.pidfd_open(pid)
        try:
            # Verify ancestry after pinning the process, never signal a recycled PID.
            if verify(pid):
                self.thread = threading.Thread(target=self.watch, args=(out, pid), daemon=True)
                self.thread.start()
        except BaseException:
            os.close(self.fd)
            raise

    def close(self):
        self.stop.set()
        if self.thread:
            self.thread.join()
        os.close(self.fd)

    def watch(self, out, pid):
        exit_event = select.poll()
        exit_event.register(self.fd, select.POLLIN)
        devices = set()
        next_scan = 0
        while not self.stop.is_set() and not exit_event.poll(0):
            try:
                now = time.monotonic()
                if now >= next_scan:
                    devices.update(adapters(pid))
                    next_scan = now + (4 if devices else 1)
                reason = None
                for device in devices:
                    sample = headroom(device)
                    if exhausted(sample):
                        reason = dict(reason="AMD VRAM desktop reserve reached", **sample)
                        break
            except (OSError, ValueError) as error:
                reason = dict(reason="GPU headroom observation failed", error=str(error))
            if reason is not None:
                try:
                    signal.pidfd_send_signal(self.fd, signal.SIGKILL)
                except ProcessLookupError:
                    return
                write_json(out / "gpu-headroom-stop.json", dict(pid=pid, **reason))
                print(f"Stopped game to protect desktop GPU: {reason}", flush=True)
                return
            self.stop.wait(0.25)
