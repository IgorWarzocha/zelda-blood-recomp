"""Whole-job reservations shared by concurrent exact workers in one lease."""
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import time


MIB = 1024 * 1024


def available_bytes():
    values = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    available = int(values["MemAvailable"].split()[0]) * 1024
    group = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                 if line.startswith("0::"))
    base = Path("/sys/fs/cgroup")
    current = base / group.lstrip("/")
    if not current.is_relative_to(base) or ".." in current.parts:
        raise ValueError("invalid compiler cgroup")
    while True:
        for name in ("memory.max", "memory.high"):
            try:
                limit = (current / name).read_text().strip()
            except FileNotFoundError:
                continue
            if limit != "max":
                used = int((current / "memory.current").read_text())
                available = min(available, max(0, int(limit) - used))
        if current == base:
            break
        current = current.parent
    return max(0, available - 2048 * MIB)


def identity(pid):
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return fields[19]
    except FileNotFoundError:
        return None


@contextmanager
def ledger(run):
    with (run / "cold-budget.lock").open("a+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = run / "cold-budget.json"
        state = json.loads(path.read_text()) if path.exists() else {"next": 0, "jobs": {}}
        state["jobs"] = {token: job for token, job in state["jobs"].items()
                         if identity(job["pid"]) == job["start"]}
        yield state
        temporary = path.with_suffix(".partial")
        temporary.write_text(json.dumps(state))
        temporary.replace(path)


@contextmanager
def reservation(run, token, estimate, previous):
    # The verified process-group leader survives cancellation until the entire
    # owned group is reaped. An exited compiler child alone cannot free credits.
    pid = os.getpgrp()
    start = identity(pid)
    if start is None:
        raise RuntimeError("native cold reservation lacks its owned process group")
    registered = False
    deadline = time.monotonic() + 60
    try:
        while True:
            if (run / (token + ".cancelled")).exists():
                raise RuntimeError("native server cold job cancelled during admission")
            credits = None
            with ledger(run) as state:
                jobs = state["jobs"]
                if not registered:
                    if token in jobs:
                        raise RuntimeError("duplicate live native cold reservation")
                    jobs[token] = {"pid": pid, "start": start, "order": state["next"], "credits": 0}
                    state["next"] += 1
                    registered = True
                job = jobs[token]
                waiting = [(value["order"], key) for key, value in jobs.items() if not value["credits"]]
                if min(waiting)[1] == token:
                    reserved = sum(value["credits"] for value in jobs.values())
                    # Reserve the remaining whole-job envelope as well as the
                    # observed kernel usage. Current RSS is not a future peak.
                    headroom = max(0, available_bytes() - reserved)
                    if reserved == 0 or headroom >= estimate:
                        credits = min(estimate, headroom)
                        if credits < 256 * MIB or credits <= previous:
                            raise RuntimeError("native server cold job lacks physical memory headroom")
                        job["credits"] = credits
            if credits is not None:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("native server cold job memory admission timed out")
            time.sleep(0.025)
        yield credits
    finally:
        if registered:
            with ledger(run) as state:
                state["jobs"].pop(token, None)
