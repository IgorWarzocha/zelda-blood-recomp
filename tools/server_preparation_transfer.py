"""Observed process output and real content-byte progress for selected transfers."""
import json
import os
import re
import selectors
import shlex
import subprocess
import time


def output_records(session, command, receive, *, log_output=True):
    with (session.directory / "transport.log").open("ab", buffering=0) as log:
        log.write((shlex.join(command) + "\n").encode())
        process = session._spawn(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=log)
        pending = b""
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                while True:
                    session._check()
                    if not selector.select(timeout=0.1):
                        continue
                    chunk = os.read(process.stdout.fileno(), 65536)
                    if not chunk:
                        break
                    if log_output:
                        log.write(chunk)
                    lines = re.split(b"[\r\n]", pending + chunk)
                    pending = lines.pop()
                    if len(pending) > 128 * 1024 * 1024:
                        raise ValueError("oversize preparation process record")
                    for line in lines:
                        if line:
                            receive(line.decode())
            if pending:
                receive(pending.decode())
            while process.poll() is None:
                session._check()
                session.stop.wait(0.05)
            if process.returncode:
                raise RuntimeError(f"preparation process exited {process.returncode}; see transport.log")
        finally:
            session._reap(process)
            process.stdout.close()


def phase_progress(session, phase, label):
    last = 0
    started = time.monotonic()
    def publish(facts):
        nonlocal last
        if session.pipeline is not None and session.pipeline.server_unused.is_set():
            return
        now = time.monotonic()
        if now - last >= 0.25 or facts["files_done"] == facts["files_total"]:
            facts["stage_elapsed_ms"] = int((now - started) * 1000)
            with session.status_lock:
                session._status(phase, input_group=label, **facts)
                with (session.directory / "preparation-stages.jsonl").open("a") as output:
                    output.write(json.dumps(dict(time=time.time(), phase=phase, input_group=label, **facts)) + "\n")
            last = now
    return publish


def transfer(session, arguments, files_total, bytes_total, label):
    from server_preparation_setup import mirror_command

    publish = phase_progress(session, "transferring", label)
    facts = dict(files_done=0, files_total=files_total, bytes_done=0, bytes_total=bytes_total)
    publish(dict(facts))
    completed_bytes = 0
    def receive(line):
        nonlocal completed_bytes
        if line.startswith("ZELDA_TRANSFER\t"):
            _, item, size, _wire, _name = line.split("\t", 4)
            if item[1:2] != "f":
                return
            facts["files_done"] += 1
            completed_bytes += int(size)
            facts["bytes_done"] = max(facts["bytes_done"], completed_bytes)
        elif match := re.match(r"\s*([\d,]+)\s+\d+%", line):
            facts["bytes_done"] = max(facts["bytes_done"], int(match[1].replace(",", "")))
        facts["bytes_done"] = min(facts["bytes_done"], bytes_total)
        publish(dict(facts))
    output_records(session, mirror_command(session, ["--info=progress2", "--outbuf=L",
        "--out-format=ZELDA_TRANSFER\t%i\t%l\t%b\t%n", *arguments]), receive)
    publish(dict(files_done=files_total, files_total=files_total, bytes_done=bytes_total, bytes_total=bytes_total))
