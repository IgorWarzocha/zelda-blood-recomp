"""Opt-in, one-window stock AMD DPM comparison; never run at import time."""
import json
import signal
import subprocess
import threading
import time


class Comparison:
    # Supported kernel interface; not an OverDrive clock/voltage adjustment:
    # https://docs.kernel.org/gpu/amdgpu/thermal.html#power-dpm-force-performance-level
    def __init__(self, telemetry):
        self.telemetry = telemetry
        self.path = telemetry.root / "power_dpm_force_performance_level"
        self.original = self.path.read_text().strip()
        if self.original != "auto":
            raise ValueError("DPM comparison requires original performance level auto; nothing changed")
        permission = subprocess.run(["sudo", "-n", "-l", "/usr/bin/tee", str(self.path)],
                                    text=True, capture_output=True, timeout=3)
        if permission.returncode:
            raise PermissionError("DPM write permission unavailable; no settings changed: " + permission.stderr)
        self.stop = threading.Event()
        self.worker = None
        self.signals = {}
        self.dirty = False
        self.error = None
        self.meta = dict(state="armed", pci=telemetry.metadata["pci"], original=self.original,
                         duration_seconds=60, phases=[], events=[],
                         intervention="auto then profile_peak, stock clock levels; no voltage, offset, power-cap or workload-profile writes",
                         cleanup_boundary="normal/error exits and INT/TERM/HUP restore original; SIGKILL, kernel failure and power loss cannot run in-process cleanup")
        self.meta["original_workload_profile"] = (telemetry.root / "pp_power_profile_mode").read_text().strip()
        self.cap = telemetry.hwmon / "power1_cap" if telemetry.hwmon else None
        self.meta["original_power_cap_uw"] = self.cap.read_text().strip() if self.cap else None
        self.save()

    def save(self):
        path = self.telemetry.out / "gpu-dpm-comparison.json"
        pending = path.with_suffix(".pending")
        pending.write_text(json.dumps(self.meta, indent=2))
        pending.replace(path)

    def __enter__(self):
        for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            self.signals[number] = signal.getsignal(number)
            signal.signal(number, self.interrupt)
        return self

    def interrupt(self, number, _frame):
        self.stop.set()
        raise SystemExit(128 + number)

    def __exit__(self, *_):
        # A second termination request must not interrupt restoration/join.
        for number in self.signals:
            signal.signal(number, signal.SIG_IGN)
        try:
            self.stop.set()
            if self.worker:
                self.worker.join()
            else:
                self.meta.update(state="not-started", reason="run exited before comparison window")
                self.save()
            if self.error:
                raise RuntimeError(self.error)
        finally:
            for number, handler in self.signals.items():
                signal.signal(number, handler)

    def observe(self):
        if self.worker is not None and not self.worker.is_alive() and self.error:
            raise RuntimeError(self.error)
        if self.worker is None and self.telemetry.anchor is not None and not self.telemetry.closed:
            self.worker = threading.Thread(target=self.run, name="amdgpu-dpm-window")
            self.worker.start()

    def write(self, level):
        # Exact node and stock modes only. Existing sudo policy permits tee;
        # -n fails visibly instead of hanging the game for a password prompt.
        event = dict(requested=level, begin_wall_ns=time.time_ns())
        self.meta["events"].append(event)
        self.save()
        result = subprocess.run(["sudo", "-n", "/usr/bin/tee", str(self.path)],
                                input=level + "\n", text=True, capture_output=True, timeout=3)
        observed = self.path.read_text().strip()
        event.update(end_wall_ns=time.time_ns(), returncode=result.returncode,
                     observed=observed, stderr=result.stderr)
        self.save()
        if result.returncode or observed != level:
            raise RuntimeError(f"AMD DPM {level} rejected: observed={observed}, {result.stderr.strip()}")

    def run(self):
        started = time.monotonic()
        start_wall = time.time_ns()
        deadline = started + 60
        phase = None
        try:
            if self.path.read_text().strip() != self.original:
                raise RuntimeError("AMD DPM changed externally before comparison; refusing intervention")
            self.meta.update(state="capturing", started_wall_ns=start_wall,
                             deadline_wall_ns=start_wall + 60_000_000_000)
            phase = dict(name="auto", begin_wall_ns=start_wall)
            self.meta["phases"].append(phase)
            self.save()
            if self.stop.wait(max(0, started + 30 - time.monotonic())):
                return
            phase["end_wall_ns"] = time.time_ns()
            # Restore even if a write fails after changing the device state.
            self.dirty = True
            self.write("profile_peak")
            phase = dict(name="profile_peak", begin_wall_ns=time.time_ns())
            self.meta["phases"].append(phase)
            self.save()
            self.stop.wait(max(0, deadline - time.monotonic()))
        except Exception as error:
            self.error = str(error)
        finally:
            if phase is not None:
                phase.setdefault("end_wall_ns", time.time_ns())
            if self.dirty:
                try:
                    self.write(self.original)
                    self.meta["restored"] = True
                except Exception as error:
                    self.error = f"AMD DPM RESTORATION FAILED: {error}; original={self.original} node={self.path}"
                    self.meta["restored"] = False
            else:
                try:
                    self.meta["restored"] = self.path.read_text().strip() == self.original
                except OSError as error:
                    self.error = f"AMD DPM final-state read failed: {error}"
                    self.meta["restored"] = False
            try:
                self.meta["final_workload_profile"] = (self.telemetry.root / "pp_power_profile_mode").read_text().strip()
                self.meta["final_power_cap_uw"] = self.cap.read_text().strip() if self.cap else None
            except OSError as error:
                self.meta["final_untouched_settings_error"] = str(error)
            self.meta.update(state="failed" if self.error else "closed", error=self.error,
                             finished_wall_ns=time.time_ns(),
                             elapsed_seconds=time.monotonic() - started)
            self.save()
