"""Supported perf FIFO control and bounded run-cgroup observations."""
import json
import os
from pathlib import Path
import select
import signal
import hashlib
import shutil
import subprocess
import threading
import time


# Live game address spaces can outlast perf's 500 ms map synthesis default.
# Keep task/MMAP synthesis enabled; the caller still owns the total edge budget.
TARGET_MAP_TIMEOUT_MS = 1500


class Recording:
    def __init__(self, output, name, arguments, evidence, save, *, privileged=True):
        self.output, self.name = output, name
        self.evidence, self.save = evidence, save
        self.ctl = output / (name + "-control.fifo")
        self.ack = output / (name + "-ack.fifo")
        self.data = output / (name + ".data")
        self.process = None
        self.fds = []
        self.log = None
        pages = "64" if not privileged else "4096" if name.startswith("futex") else "1024"
        map_timeout = ["--proc-map-timeout", str(TARGET_MAP_TIMEOUT_MS)] if "-p" in arguments else []
        self.command = (["sudo", "-n"] if privileged else []) + ["perf", "record", *arguments, *map_timeout,
                        "-k", "mono", "-N", "-B", "-m", pages, "-D", "-1",
                        "--control", f"fifo:{self.ctl},{self.ack}", "-o", str(self.data)]

    def start(self, *, deadline=None):
        self.evidence["command"] = self.command
        for path in (self.ctl, self.ack):
            os.mkfifo(path, 0o600)
            self.fds.append(os.open(path, os.O_RDWR | os.O_NONBLOCK))
        self.log = (self.output / (self.name + "-record.err")).open("x")
        self.process = subprocess.Popen(self.command, stdout=self.log, stderr=self.log)
        self.control("ping", deadline=deadline)

    def control(self, command, *, deadline=None):
        cutoff = time.monotonic() + 20
        if deadline is not None:
            cutoff = min(cutoff, deadline)
        if time.monotonic() >= cutoff:
            raise TimeoutError(f"{self.name}: no time left for perf {command} ACK")
        os.write(self.fds[0], (command + "\n").encode())
        answer, expected = b"", b"ack\n\0"
        # Linux evlist__ctlfd_ack writes sizeof("ack\n"), including NUL.
        while len(answer) < len(expected):
            if self.process.poll() is not None:
                raise RuntimeError(f"{self.name}: perf exited {self.process.returncode} before {command} ACK")
            remaining = cutoff - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"{self.name}: perf {command} ACK timeout")
            if select.select([self.fds[1]], [], [], min(0.1, remaining))[0]:
                answer += os.read(self.fds[1], len(expected) - len(answer))
        if answer != expected:
            raise RuntimeError(f"{self.name}: unexpected ACK {answer!r}")
        ack_ns = time.monotonic_ns()
        if ack_ns / 1e9 >= cutoff:
            raise TimeoutError(f"{self.name}: perf {command} ACK arrived after deadline")
        self.evidence[command + "_ack_ns"] = ack_ns
        self.save()

    def close(self):
        if self.process is not None:
            if self.process.poll() is None:
                self.process.send_signal(signal.SIGINT)
            try:
                self.evidence["returncode"] = self.process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.evidence["returncode"] = self.process.wait()
                self.evidence["forced_kill"] = True
        if self.log is not None:
            self.log.close()
        for fd in self.fds:
            os.close(fd)
        for path in (self.ctl, self.ack):
            path.unlink(missing_ok=True)
        if self.data.exists():
            try:
                status = self.data.stat()
                if (status.st_uid, status.st_gid) == (os.getuid(), os.getgid()):
                    self.evidence.update(ownership_returncode=0, ownership="already-current-user")
                else:
                    owner = subprocess.run(["sudo", "-n", "chown", "--",
                                            f"{os.getuid()}:{os.getgid()}", str(self.data)],
                                           capture_output=True, text=True, timeout=10)
                    self.evidence["ownership_returncode"] = owner.returncode
                    if owner.returncode:
                        self.evidence["ownership_error"] = owner.stderr.strip()
                if self.evidence.get("ownership_returncode") == 0:
                    self.data.chmod(0o600)
            except (OSError, subprocess.TimeoutExpired) as error:
                self.evidence["ownership_error"] = str(error)
            if "ownership_error" in self.evidence:
                print(f"{self.name}: ownership transfer FAILED: {self.evidence['ownership_error']}", flush=True)
        self.save()


class Pressure:
    def __init__(self, pid, output):
        self.output = output
        group = next(line.split(":", 2)[2] for line in
                     Path(f"/proc/{pid}/cgroup").read_text().splitlines()
                     if line.startswith("0::"))
        directory = Path("/sys/fs/cgroup") / group.lstrip("/")
        self.groups = [directory]
        # Include run and shared CPU-envelope ancestors, not unrelated cgroups.
        self.groups += [p for p in directory.parents if p.name.startswith("zelda_cpu")]
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.sample)

    def sample(self):
        with self.output.open("x") as stream:
            while not self.stop.is_set():
                row = dict(monotonic_ns=time.monotonic_ns(), groups={})
                for group in self.groups:
                    values = {}
                    for name in ("cpu.stat", "cpu.pressure", "cpu.max"):
                        try:
                            values[name] = (group / name).read_text().strip()
                        except OSError as error:
                            values[name] = dict(error=str(error))
                    row["groups"][str(group)] = values
                stream.write(json.dumps(row) + "\n")
                stream.flush()
                self.stop.wait(0.01)

    def start(self):
        self.thread.start()

    def close(self):
        self.stop.set()
        if self.thread.ident is not None:
            self.thread.join()


def decoder_configuration(binary, requested):
    """Select a compiled-in offline backend before launching the workload."""
    executable = shutil.which(binary)
    if executable is None:
        raise ValueError(f"perf decoder does not exist: {binary}")
    executable = str(Path(executable).resolve())
    result = subprocess.run([executable, "version", "--build-options"],
                            text=True, capture_output=True, timeout=5, check=True)
    features = {}
    for line in result.stdout.splitlines():
        name, _, value = line.strip().partition(":")
        features[name] = "[on]" in value.replace(" ", "")
    supported = {name for name, feature in
                 (("libunwind", "libunwind"), ("libdw", "libdw-dwarf-unwind"))
                 if features.get(feature)}
    if requested and requested not in supported:
        raise ValueError(f"{executable} was built without {requested} support")
    selected = requested or next((name for name in ("libunwind", "libdw")
                                  if name in supported), None)
    with Path(executable).open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return dict(executable=executable, sha256=digest, build_options=result.stdout,
                unwind=selected, inline_symbols=False)

def export_recordings(recordings, decoder):
    """Export real recorded data, including raw IPs when unwinding fails."""
    for recording in recordings:
        if not recording.data.exists() or recording.evidence.get("ownership_returncode") != 0:
            continue
        formats = [(recording.name + "-events.txt", [])]
        if recording.name == "perf":
            unwind = ["--unwind-style", decoder["unwind"]] if decoder["unwind"] else []
            recording.evidence["decoder"] = decoder
            recording.evidence["samples_unwind"] = decoder["unwind"] or "perf default"
            formats = [("samples.txt", [*unwind, "--no-inline", "-F", "tid,time,ip,sym,dso,dsoff"]),
                       ("ips.txt", ["-G", "-F", "tid,time,ip,sym,dso"])]
            if "--switch-events" in recording.command:
                formats.append(("switches.txt", ["--show-switch-events", "-G", "-F", "tid,time"]))
        for name, arguments in formats:
            executable = decoder["executable"] if recording.name == "perf" else "perf"
            command = [executable, "script", "--ns", "--show-lost-events",
                       "-i", str(recording.data), *arguments]
            recording.evidence.setdefault("exports", {})[name] = command
            with (recording.output / name).open("x") as stream, \
                    (recording.output / (name + ".err")).open("x") as errors:
                try:
                    result = subprocess.run(command, stdout=stream, stderr=errors, timeout=90)
                    recording.evidence[name + "_returncode"] = result.returncode
                except subprocess.TimeoutExpired:
                    recording.evidence[name + "_error"] = "export timed out after 90 seconds"
            recording.save()
