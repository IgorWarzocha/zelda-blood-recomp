#!/usr/bin/env python3
"""Prepare retained native compute and graphics pipelines without running the game.

The host uses the actual desktop device and the profile's observed recipes.
It holds the same exclusive profile lease as ordinary gameplay. Existing shader
and device caches stay in place. The native loading window can cancel accepted
work, which is drained before the host releases the profile.

Run through hc run --bg. Supply a matching prebuilt host and its compiler ID.
Exit 0 means eligible retained inventory completed, 2 means incomplete coverage,
and 1 means failure or cancellation. This does not establish whole-title coverage.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

import run_resources
from run_memory import write_json
from run_owned_process import HostProcess
from observed_shader_selection import select_pipelines


ROOT = Path(__file__).resolve().parents[1]
HEX = re.compile(r"[a-f0-9]{64}\Z")
FIELDS = re.compile(r"\b([a-z_]+)=([^\s;]+)")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def summaries(path):
    """Read only this owned process's log, never enumerate a source cache."""
    result = {}
    markers = {
        "compute": "native.startup compute observed=",
        "graphics": "nvn: graphics startup inventory=",
        "completion": "nvn: offline pipeline preparation finished ",
    }
    cancelled = False
    with path.open(errors="replace") as stream:
        for line in stream:
            cancelled |= ("offline pipeline preparation cancelled" in line
                          or "window closed during offline pipeline preparation" in line)
            for kind, marker in markers.items():
                if line.startswith(marker):
                    if kind in result:
                        raise ValueError(f"duplicate {kind} preparation summary")
                    values = dict(FIELDS.findall(line))
                    result[kind] = {
                        key: int(value) if value.isdecimal() else
                        value == "true" if value in ("true", "false") else value
                        for key, value in values.items()
                    }
    return result, cancelled


def inspect_host(executable, expected):
    result = subprocess.run([str(executable), "--compiler-id"], cwd=ROOT,
                            capture_output=True, text=True, timeout=30)
    actual = result.stdout.strip()
    if result.returncode or actual != expected:
        raise ValueError(f"host compiler identity mismatch: expected {expected}, got {actual!r}")
    return dict(path=str(executable), sha256=digest(executable), compiler=actual)


def wait_owned(process, owner, cancel, state):
    while process.poll() is None:
        try:
            owner.find()
        except (OSError, RuntimeError, ValueError) as error:
            state["identity_error"] = str(error)
        if state["requested"] and not state["published"]:
            cancel.touch(exist_ok=True)
            state.update(published=True, requested_monotonic_ns=time.monotonic_ns())
            print("Cancellation requested. Waiting for admitted preparation work to retire.",
                  flush=True)
        try:
            process.wait(timeout=0.1)
        except subprocess.TimeoutExpired:
            pass
    return process.returncode


def run(args):
    profile, executable, out = args.profile.resolve(), args.host.resolve(), args.out.resolve()
    if out == profile or out.is_relative_to(profile) or profile.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the selected profile")
    if not HEX.fullmatch(args.expected_compiler_id):
        raise ValueError("expected compiler identity must be 64 lowercase hex digits")
    out.mkdir(parents=True, exist_ok=False)
    run_resources.register_evidence(out)
    scope = "selected" if args.from_run else "retained"
    result = dict(schema=1, ok=False, status="failed", scope=f"{scope}-native-pipelines",
                  profile=str(profile), gameplay_verified=False, whole_title_coverage=False,
                  started_monotonic_ns=time.monotonic_ns())
    command = None
    process = None
    cancel = out / "cancel"
    state = dict(requested=False, published=False)
    old_handlers = {}

    def request_cancel(_signum, _frame):
        state["requested"] = True

    try:
        host = inspect_host(executable, args.expected_compiler_id)
        command = [str(executable), "--prepare-pipelines", str(profile),
                   "--cancel-file", str(cancel)]
        if args.from_run:
            selection, captured = select_pipelines(args.from_run, profile)
            (out / "selection.tsv").write_text(selection)
            command += ["--selection", str(out / "selection.tsv")]
            result["captured"] = captured
        result.update(host=host, command=command, resources=run_resources.settings(args.cpu_limit))
        write_json(out / "run.json", result)
        for signum in (signal.SIGINT, signal.SIGTERM):
            old_handlers[signum] = signal.signal(signum, request_cancel)
        with (out / "host.out").open("wb") as output, (out / "host.err").open("wb") as errors:
            with HostProcess(os.getpid(), command, out) as owner:
                process = subprocess.Popen(command, cwd=ROOT, stdout=output, stderr=errors,
                                           start_new_session=True)
                result["host_pid"] = process.pid
                try:
                    status = wait_owned(process, owner, cancel, state)
                finally:
                    if process.poll() is None:
                        state["requested"] = True
                        wait_owned(process, owner, cancel, state)
                result.update(host_returncode=status, host_reaped=True,
                              host_identity=owner.record)
        qualified_owner = (owner.record is not None
                           and owner.record["pid"] == process.pid)
        result["host_identity_qualified"] = qualified_owner
        observed, window_cancelled = summaries(out / "host.err")
        result["observed"] = observed
        completion = observed.get("completion")
        checked = (completion is not None and completion.get("native") is True
                   and completion.get("compiler") == args.expected_compiler_id
                   and completion.get("scope") == scope
                   and type(completion.get("compute_complete")) is bool
                   and type(completion.get("graphics_complete")) is bool)
        same_host = digest(executable) == host["sha256"]
        cancelled = state["requested"] or cancel.exists() or window_cancelled
        complete = checked and all(completion[key] for key in
                                   ("compute_complete", "graphics_complete"))
        result.update(cancelled=cancelled, binary_unchanged=same_host,
                      selected_scope_complete=bool(complete and status == 0
                                                         and same_host and not cancelled
                                                         and qualified_owner
                                                         and "identity_error" not in state))
        if cancelled:
            result["status"] = "cancelled"
        elif (checked and same_host and qualified_owner and "identity_error" not in state
              and status == (0 if complete else 2)):
            result.update(ok=bool(complete),
                          status="complete" if complete else "coverage-incomplete")
        else:
            result["error"] = "host exit, compiler, binary or completion receipt did not qualify"
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        result["error"] = str(error) or type(error).__name__
    finally:
        for signum, handler in old_handlers.items():
            signal.signal(signum, handler)
        result.update(cancellation=state, finished_monotonic_ns=time.monotonic_ns())
        if process is not None:
            result["host_returncode"] = process.poll()
            result["host_reaped"] = process.returncode is not None
        write_json(out / "result.json", result)
    print(json.dumps(result, indent=2), flush=True)
    return 0 if result["ok"] else 2 if result["status"] == "coverage-incomplete" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", required=True, type=Path)
    parser.add_argument("--from-run", type=Path,
                        help="prepare only exact graphics driver requests and observed compute declarations from this finished run")
    parser.add_argument("--expected-compiler-id", required=True)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--host", type=Path, default=ROOT / "target/release/host",
                        help="matching prebuilt native host")
    parser.add_argument("--cpu-limit", type=int, default=75)
    args = parser.parse_args()
    status = run_resources.enter(args.cpu_limit, entrypoint=__file__)
    if status is not None:
        return status
    try:
        return run(args)
    except (OSError, ValueError, RuntimeError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
