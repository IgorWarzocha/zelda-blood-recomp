"""Build the actual host and retain CPU use and affinity from Cargo startup."""
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import time

from run_memory import cgroup_directory, table


def sample(group, started):
    masks = Counter()
    processes = Counter()
    for pid in (group / "cgroup.procs").read_text().split():
        proc = Path("/proc") / pid
        try:
            name = (proc / "comm").read_text().strip()
            if name == "rustc":
                args = (proc / "cmdline").read_bytes().split(b"\0")
                if b"--crate-name" in args:
                    name += ":" + os.fsdecode(args[args.index(b"--crate-name") + 1])
            processes[name] += 1
            for thread in (proc / "task").iterdir():
                try:
                    mask = tuple(sorted(os.sched_getaffinity(int(thread.name))))
                    masks[mask] += 1
                except ProcessLookupError:
                    pass
        except (FileNotFoundError, ProcessLookupError):
            pass
    return dict(elapsed_s=time.monotonic() - started, processes=processes,
                thread_affinities=[dict(cpus=mask, threads=n) for mask, n in masks.items()],
                cpu=table((group / "cpu.stat").read_text()))


def build(out, env, jobs):
    env = env | {"CARGO_PROFILE_RELEASE_DEBUG": "2"}
    for name in ("C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"):
        env.pop(name, None)
    argv = ["cargo", "build", "--jobs", str(jobs), "--timings", "--release",
            "--offline", "--locked", "-p", "host", "--bin", "host"]
    if env.get("ZELDA_NVN_BACKEND") == "nvn-old":
        argv += ["--features", "legacy-nvn"]
    group = cgroup_directory(next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                                  if line.startswith("0::")))
    print(f"Rust host build: {jobs} Cargo jobs; CPU samples: {out / 'build-cpu.jsonl'}", flush=True)
    started = time.monotonic()
    with (out / "build.log").open("x") as log, (out / "build-cpu.jsonl").open("x") as samples:
        def record():
            try:
                row = sample(group, started)
            except (OSError, ValueError) as error:
                row = dict(elapsed_s=time.monotonic() - started, unavailable=str(error))
            print(json.dumps(row), file=samples, flush=True)
        record()
        with subprocess.Popen(argv, env=env, stdout=log, stderr=subprocess.STDOUT) as cargo:
            while True:
                try:
                    cargo.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    record()
                else:
                    break
        record()
    (out / "build-result.json").write_text(json.dumps(dict(
        exit_code=cargo.returncode, jobs=jobs, elapsed_seconds=time.monotonic() - started)))
    return cargo.returncode
