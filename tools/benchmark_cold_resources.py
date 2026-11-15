"""Local server observations for the captured production-lease benchmark."""
import json
from pathlib import Path
import re


class Resources:
    def __init__(self, session):
        self.run = Path(session.remote)
        self.slice = session.remote_slice
        self.group = None
        self.samples = []

    def sample(self, elapsed_ms):
        path = self.run / "cold-budget.json"
        jobs = json.loads(path.read_text())["jobs"] if path.exists() else {}
        admitted = sum(bool(job["credits"]) for job in jobs.values())
        running = 0
        for job in jobs.values():
            pid = job["pid"]
            try:
                if self.group is None:
                    name = Path(f"/proc/{pid}/cgroup").read_text().strip().split("::", 1)[1]
                    group = Path("/sys/fs/cgroup") / name.lstrip("/")
                    self.group = next(p for p in (group, *group.parents) if p.name == self.slice)
                pending = [str(pid)]
                while pending:
                    child = pending.pop()
                    try:
                        running += Path(f"/proc/{child}/comm").read_text().strip() == "prepare-shaders"
                        pending.extend(Path(f"/proc/{child}/task/{child}/children").read_text().split())
                    except FileNotFoundError:
                        pass
            except FileNotFoundError:
                pass
        current = int((self.group / "memory.current").read_text()) if self.group else None
        self.samples.append(dict(ms=round(elapsed_ms, 3), admitted=admitted,
                                 running_compilers=running, waiting=len(jobs) - admitted,
                                 reserved_bytes=sum(job["credits"] for job in jobs.values()),
                                 memory_current=current))

    def finish(self, output, live, jobs):
        (output / "resources.json").write_text(json.dumps(self.samples) + "\n")
        waits, compiles = [], []
        for job in jobs:
            detail = (live / (job["token"] + ".err")).read_text()
            waits.extend(map(float, re.findall(r"admission_ms=([\d.]+)", detail)))
            compiles.extend(map(int, re.findall(
                r"native.artifact_compile end .*?success=true elapsed_ms=(\d+)", detail)))
        if len(waits) != len(jobs) or len(compiles) != len(jobs):
            raise ValueError("missing single-attempt admission/compile evidence")
        return dict(max_admitted=max(s["admitted"] for s in self.samples),
                    max_running_compilers=max(s["running_compilers"] for s in self.samples),
                    max_credit_waiters=max(s["waiting"] for s in self.samples),
                    sampled_memory_max=max((s["memory_current"] or 0) for s in self.samples),
                    memory_peak=int((self.group / "memory.peak").read_text()) if self.group else None,
                    admission_ms=waits, compile_ms=compiles,
                    compile_tail_ms=max(compiles), admission_tail_ms=max(waits))
