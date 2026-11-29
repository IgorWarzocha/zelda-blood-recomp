"""SSH pipe lease, verified process ownership, and progressive file reads."""
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
from pathlib import Path, PurePosixPath
import re
import select
import shutil
import signal
import subprocess
import sys
import time
import cpu_envelope


def write_json(path, value):
    temporary = path.with_suffix(".partial")
    temporary.write_text(json.dumps(value))
    temporary.replace(path)


def process_identity(pid):
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[2]), int(fields[3]), fields[19]
    except FileNotFoundError:
        return None


def cancel_process(run, metadata):
    try:
        record = json.loads(metadata.read_text())
    except FileNotFoundError:
        return
    pid = record["pid"]
    if type(pid) is not int or pid <= 1 or record["run"] != str(run):
        raise ValueError("invalid remote owned-process receipt")
    identity = process_identity(pid)
    if identity is None or identity[2] != record["start"]:
        return  # Exited or PID reused: never signal the replacement process.
    try:
        command = Path(f"/proc/{pid}/cmdline").read_bytes()
    except FileNotFoundError:
        return
    mode = record.get("mode", "run")
    expected = [str(run / "helper.py"), mode, str(run.parents[2]), str(run)]
    if mode == "run-cold":
        token = record.get("cold_token", "")
        if not re.fullmatch(r"[0-9a-f]{64}", token):
            raise ValueError("invalid remote cold-process receipt")
        expected.append(token)
    elif mode != "run":
        raise ValueError("invalid remote owned-process mode")
    argv = command.rstrip(b"\x00").split(b"\x00")
    if identity[:2] != (pid, pid) or argv[1:-1] != [value.encode() for value in expected]:
        raise ValueError("remote owned-process identity verification failed")
    try:
        pidfd = os.pidfd_open(pid)
    except ProcessLookupError:
        return
    try:
        if process_identity(pid) != identity:
            return
        try:
            os.killpg(pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        if select.select([pidfd], [], [], 1.5)[0]:
            return
        if process_identity(pid) == identity:
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                return
        if not select.select([pidfd], [], [], 2)[0]:
            raise RuntimeError("owned remote group leader did not exit after KILL")
    finally:
        os.close(pidfd)


def cancel_owned(run, cold_token=None):
    if cold_token is None:
        records = [run / "process.json", *sorted(run.glob("*.process.json"))]
    else:
        records = [run / (cold_token + ".process.json")]
        legacy = run / "process.json"
        try:
            if json.loads(legacy.read_text()).get("cold_token") == cold_token:
                records.append(legacy)
        except FileNotFoundError:
            pass
    # Reap independent groups within one lease cleanup window. Sequential TERM
    # grace periods would exceed the controller deadline once jobs overlap.
    with ThreadPoolExecutor(max_workers=min(8, len(records))) as workers:
        futures = [workers.submit(cancel_process, run, metadata) for metadata in records]
        failures = []
        for future in futures:
            try:
                future.result()
            except Exception as error:
                failures.append(error)
        if failures:
            raise failures[0]


def run_owned(root, run, command, cold_token=None):
    if os.getsid(0) != os.getpid() or os.getpgrp() != os.getpid():
        os.setsid()
    # The lease supervisor performs TERM then KILL. Keeping the group leader
    # alive until its child exits makes start-time verification authoritative.
    cancelled = False

    def terminating(_signal, _frame):
        nonlocal cancelled
        cancelled = True

    signal.signal(signal.SIGTERM, terminating)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    pid = os.getpid()
    metadata = run / (cold_token + ".process.json" if cold_token else "process.json")
    registered = False
    try:
        def child_signals():
            signal.signal(signal.SIGTERM, signal.SIG_DFL)
            signal.signal(signal.SIGHUP, signal.SIG_DFL)

        with (root / "registration.lock").open("a+") as registration:
            fcntl.flock(registration, fcntl.LOCK_EX)
            if cold_token is not None and (run / (cold_token + ".cancelled")).exists():
                return 0
            owner = json.loads((root / "active-owner.json").read_text())
            if owner["run"] != str(run):
                raise RuntimeError("producer no longer owns the server lease")
            with (root / "active.lock").open("a+") as lease:
                try:
                    fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass
                else:
                    raise RuntimeError("producer transport lease is no longer alive")
            write_json(metadata, {"pid": pid, "start": process_identity(pid)[2], "run": str(run),
                                  "mode": "run-cold" if cold_token else "run", "cold_token": cold_token})
            registered = True
            # Stream producers receive chunk claims on this SSH stdin. Build
            # commands still inherit their caller's DEVNULL.
            child = subprocess.Popen(["sh", "-c", command],
                                     preexec_fn=child_signals)
        code = child.wait()
        # Do not release the group leader's PID while its cancelled descendants
        # may still exist. The lease supervisor sends verified group KILL next.
        while cancelled:
            time.sleep(0.05)
        return code
    finally:
        if registered:
            metadata.unlink(missing_ok=True)


def safe_source(cache, value):
    if not isinstance(value, str) or "\\" in value or not value:
        raise ValueError("invalid fetch path")
    relative = PurePosixPath(value)
    if relative.is_absolute() or any(part in ("", ".", "..") for part in value.split("/")):
        raise ValueError("fetch path escaped native cache")
    target = cache.joinpath(*relative.parts)
    for parent in (target, *target.parents):
        if parent == cache.parent:
            break
        if parent.is_symlink():
            raise ValueError("symlink in fetch path")
    return target


def configure_quota(cpu_limit, slice_name):
    if not 1 <= cpu_limit <= 100 or not re.fullmatch(r"zelda_cpu-shader[0-9a-f]{32}\.slice", slice_name):
        raise ValueError("invalid server workload CPU envelope")
    cpu_envelope.configure_parent(cpu_limit)
    cpus = len(os.sched_getaffinity(0))
    quota_percent = cpu_limit * cpus
    if cpu_limit >= 100:
        subprocess.run(["systemctl", "--user", "set-property", "--runtime", slice_name,
                        "CPUQuota="], check=True, stdout=sys.stderr)
    else:
        subprocess.run(["systemctl", "--user", "set-property", "--runtime", slice_name,
                        f"CPUQuota={quota_percent}%"], check=True, stdout=sys.stderr)
    group = subprocess.check_output(["systemctl", "--user", "show", "--value", "-p", "ControlGroup", slice_name], text=True).strip()
    if not group.startswith("/") or ".." in group.split("/"):
        raise ValueError("invalid server workload cgroup path")
    cpu_max = Path("/sys/fs/cgroup") / group.lstrip("/") / "cpu.max"
    if cpu_limit >= 100:
        if cpu_max.exists() and cpu_max.read_text().split()[0] != "max":
            raise RuntimeError("server common cgroup CPU quota could not be uncapped")
    else:
        limit, period = cpu_max.read_text().split()
        if limit == "max" or int(limit) * 100 > quota_percent * int(period):
            raise RuntimeError("server common cgroup CPU quota was not applied")
    return dict(cpu_limit=cpu_limit, cpus=cpus, quota_percent=quota_percent, slice=slice_name,
                common_parent=cpu_envelope.COMMON)


def control(root, run, cache, cpu_limit, slice_name):
    quota = configure_quota(cpu_limit, slice_name)
    # flock is a kernel lease, not a mkdir tombstone. A dead supervisor releases
    # it automatically; the next holder verifies and reaps its recorded group.
    with (root / "active.lock").open("a+") as lease:
        deadline = time.monotonic() + 10
        while True:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise RuntimeError("another live native preparation lease owns the server")
                time.sleep(0.1)
        if (root / "active").exists():
            raise RuntimeError("legacy native preparation lock lacks verifiable process identity")
        owner = root / "active-owner.json"
        with (root / "registration.lock").open("a+") as registration:
            fcntl.flock(registration, fcntl.LOCK_EX)
            if owner.exists():
                previous = Path(json.loads(owner.read_text())["run"])
                relative = str(previous.relative_to(root)) if previous.is_relative_to(root) else ""
                if not re.fullmatch(r"[0-9a-f]{64}/runs/[0-9a-f]{32}", relative) or previous.resolve() != previous:
                    raise ValueError("invalid previous native preparation owner")
                cancel_owned(previous)
                selected = previous / "selected"
                if selected.exists():
                    shutil.rmtree(selected)
            write_json(owner, {"run": str(run), "slice": slice_name})
        try:
            output = sys.stdout.buffer
            output.write((json.dumps(dict(kind="lease", version=1, **quota)) + "\n").encode())
            output.flush()
            for line in sys.stdin.buffer:
                if len(line) > 4096:
                    raise ValueError("oversize fetch request")
                request = json.loads(line)
                if request.get("kind") != "fetch":
                    raise ValueError("unsupported transport request")
                source = safe_source(cache, request["path"])
                with source.open("rb") as content:
                    size = os.fstat(content.fileno()).st_size
                    output.write((json.dumps({"size": size}) + "\n").encode())
                    remaining = size
                    while remaining:
                        chunk = content.read(min(remaining, 1024 * 1024))
                        if not chunk:
                            raise ValueError("remote immutable file changed during transport")
                        output.write(chunk)
                        remaining -= len(chunk)
                    output.flush()
        finally:
            with (root / "registration.lock").open("a+") as registration:
                fcntl.flock(registration, fcntl.LOCK_EX)
                cancel_owned(run)
                try:
                    if cache == run / "selected/native-source" and cache.parent.exists():
                        shutil.rmtree(cache.parent)
                finally:
                    owner.unlink(missing_ok=True)


def interrupted(_signal, _frame):
    raise SystemExit("remote transport interrupted")


def main():
    mode = sys.argv[1]
    if mode == "run":
        return run_owned(Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])
    if mode == "run-cold":
        token = sys.argv[4]
        if not re.fullmatch(r"[0-9a-f]{64}", token):
            raise ValueError("invalid cold job token")
        return run_owned(Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[5], token)
    if mode == "control":
        signal.signal(signal.SIGHUP, interrupted)
        signal.signal(signal.SIGTERM, interrupted)
        control(*(Path(value) for value in sys.argv[2:5]), int(sys.argv[5]), sys.argv[6])
        return 0
    if mode == "cancel-job":
        root, run = (Path(value) for value in sys.argv[2:4])
        token = sys.argv[4]
        if not re.fullmatch(r"[0-9a-f]{64}", token):
            raise ValueError("invalid cancelled cold job token")
        with (root / "registration.lock").open("a+") as registration:
            fcntl.flock(registration, fcntl.LOCK_EX)
            (run / (token + ".cancelled")).touch()
            cancel_owned(run, token)
        return 0
    raise ValueError("unsupported preparation helper mode")


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError) as error:
        print(f"remote preparation transport: {error}", file=sys.stderr)
        sys.exit(1)
