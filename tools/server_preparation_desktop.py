"""The desktop offline producer and its aggregate, owned CPU envelope."""
import json
import os
import os
from pathlib import Path
import subprocess
import run_resources
from run_host_build import toolchain
import cpu_envelope

from server_preparation_transport import atomic_text


class Desktop:
    def __init__(self, session):
        self.session = session
        self.slice = run_resources.current_slice()
        self.work_unit = "zelda_desktop_" + session.token + ".scope"
        self.configured = False

    def command(self, arguments, *, work=False):
        if not self.configured:
            cpus = len(os.sched_getaffinity(0))
            quota = cpus * self.session.cpu_limit
            self.configured = True
            atomic_text(self.session.directory / "desktop-quota.json", json.dumps(dict(
                cpus=cpus, cpu_limit=self.session.cpu_limit, quota_percent=quota, slice=self.slice,
                common_parent=cpu_envelope.COMMON)))
        return ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=" + self.slice,
                *(["--unit=" + self.work_unit] if work else []),
                *map(str, arguments)]

    def verify(self):
        if self.session.build_cpu_executable:
            # The game build can leave an executable with a stale emission ID.
            # Cargo validates the default producer; explicit binaries and
            # frozen revisions instead require an exact prebuilt match.
            env, selected = toolchain(os.environ.copy())
            atomic_text(self.session.directory / "desktop-toolchain.json", json.dumps(selected) + "\n")
            self.session.run(self.command([
                "env", "RUSTC=" + env["RUSTC"], selected["cargo"]["executable"],
                "build", "--manifest-path", self.session.root / "shader-prep/Cargo.toml",
                "--release", "--locked", "--offline",
                "--bin", "prepare-shaders",
            ]))
        output = self.session.directory / "desktop-compiler-id"
        with output.open("xb") as stream:
            self.session.run(self.command([self.session.cpu_executable, "--compiler-id"]), stdout=stream)
        if output.read_text().strip() != self.session.expected:
            raise ValueError("desktop offline compiler differs from the execution-device request")

    def verify_active(self):
        output = self.session.directory / "desktop-cgroup"
        with output.open("wb") as stream:
            self.session.run(["systemctl", "--user", "show", "--value", "-p", "ControlGroup", self.slice], stdout=stream)
        group = output.read_text().strip()
        if not group.startswith("/") or ".." in group.split("/"):
            raise ValueError("desktop CPU envelope has no active cgroup")
        cpu_max = Path("/sys/fs/cgroup") / group.lstrip("/") / "cpu.max"
        if self.session.cpu_limit >= 100:
            if cpu_max.exists() and cpu_max.read_text().split()[0] != "max":
                raise ValueError("desktop aggregate CPU quota could not be uncapped")
        else:
            limit, period = cpu_max.read_text().split()
            maximum = len(os.sched_getaffinity(0)) * self.session.cpu_limit
            if limit == "max" or int(limit) * 100 > maximum * int(period):
                raise ValueError("desktop aggregate CPU quota was not applied")

    def close(self):
        if not self.configured:
            return
        with (self.session.directory / "desktop-cleanup.log").open("ab") as log:
            operations = [("stop", self.work_unit)]
            for operation, unit in operations:
                result = subprocess.run(["systemctl", "--user", operation, unit],
                                        stdout=log, stderr=log, timeout=8, check=False)
                if result.returncode:
                    state = subprocess.run(["systemctl", "--user", "show", "--value", "-p", "LoadState", unit],
                                           capture_output=True, text=True, timeout=8)
                    if state.stdout.strip() == "not-found":
                        continue  # A completed --collect scope has already been reaped.
                    raise RuntimeError(f"desktop preparation slice {operation} failed; see desktop-cleanup.log")
        self.configured = False
