#!/usr/bin/env python3
"""Capture a stalled ordinary-RX game from its unchanged, untraced launch.

The controller becomes GDB with exec, retaining its ancestor PID. This uses
ordinary Yama ancestor permission; no global ptrace setting or target exception
is changed. The owned runner keeps its existing input and cleanup deadlines.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time


PRESENT = re.compile(r"present.counter: frames=(\d+) last_present_ns=(\d+)")


def identity(pid):
    root = Path(f"/proc/{pid}")
    fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
    return dict(pid=pid, parent=int(fields[1]), start_ticks=int(fields[19]),
                executable=str((root / "exe").resolve()), pgid=os.getpgid(pid))


def descendant(pid, parent):
    try:
        while pid > 1:
            if pid == parent:
                return True
            pid = identity(pid)["parent"]
    except (OSError, ValueError):
        pass
    return False


def matches(record, executable=True):
    try:
        current = identity(record["pid"])
        keys = ("start_ticks", "pgid", "executable") if executable else ("start_ticks", "pgid")
        return all(current[k] == record[k] for k in keys)
    except (OSError, ValueError):
        return False


def stop_owned(record, sig):
    if matches(record, executable=False) and descendant(record["pid"], os.getpid()):
        if record["pgid"] == os.getpgrp():
            raise RuntimeError("refusing to stop the debugger's own process group")
        os.killpg(record["pgid"], sig)


def reap(receipt):
    """Leave the normal runner in charge; bound a failed controller as well."""
    runner = receipt["runner"]
    deadline = receipt["cleanup_deadline"]
    stage = 0
    while True:
        try:
            pid, status = os.waitpid(runner["pid"], os.WNOHANG)
        except ChildProcessError:
            return None
        if pid:
            return os.waitstatus_to_exitcode(status)
        if time.monotonic() >= deadline:
            sig = signal.SIGTERM if stage == 0 else signal.SIGKILL
            for record in (receipt.get("target"), runner):
                if record:
                    stop_owned(record, sig)
            receipt["cleanup_escalated"] = True
            deadline = time.monotonic() + 5
            stage += 1
            if stage > 2:
                raise RuntimeError("owned runner did not exit after SIGKILL")
        time.sleep(0.2)


def game_completed(receipt):
    """The game ends before an enclosing profiler finishes its offline work."""
    if "game_result" in receipt:
        return True
    if "run" not in receipt:
        return False
    path = Path(receipt["run"]) / "result.json"
    try:
        result = json.loads(path.read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        # run-game writes its terminal receipt after reaping the game. A read
        # can race that write; only a complete receipt ends stall observation.
        return False
    if not isinstance(result, dict) or not isinstance(result.get("status"), str):
        return False
    receipt.update(game_result=result, game_result_path=str(path),
                   game_completed_observed_ns=time.monotonic_ns())
    return True


def capture(path):
    """Executed by GDB in the original controller process, never a sibling."""
    import gdb
    path = Path(path)
    receipt = json.loads(path.read_text())
    target = receipt["target"]
    try:
        if game_completed(receipt):
            return
        if os.getpid() != receipt["controller_pid"] or not matches(target):
            raise RuntimeError("target or controller identity changed before attachment")
        if not descendant(target["pid"], os.getpid()):
            raise RuntimeError("target is no longer an owned descendant")
        receipt["attach_begin_ns"] = time.monotonic_ns()
        gdb.execute(f"attach {target['pid']}")
        if gdb.selected_inferior().pid != target["pid"]:
            raise RuntimeError("GDB attached to a different inferior")
        receipt["attached_ns"] = time.monotonic_ns()
        for command in ("info registers", "x/24i $pc-32", "bt full",
                        "thread apply all bt", "info proc mappings"):
            gdb.execute(command)
        receipt["stacks_complete_ns"] = time.monotonic_ns()
    except Exception as error:
        receipt["error"] = str(error)
        raise
    finally:
        if gdb.selected_inferior().pid == target["pid"]:
            gdb.execute("detach")
            receipt["detached_ns"] = time.monotonic_ns()
        path.write_text(json.dumps(receipt, indent=2) + "\n")
        receipt["runner_exit"] = reap(receipt)
        receipt["completed_ns"] = time.monotonic_ns()
        path.write_text(json.dumps(receipt, indent=2) + "\n")


def option(command, name, default):
    return int(command[command.index(name) + 1]) if name in command else default


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--after-seconds", type=float, required=True,
                        help="do not consider a present stall before this launch-relative time")
    parser.add_argument("--stall-seconds", type=float, default=6,
                        help="unchanged present counter required before attachment (default 6)")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER,
                        help="-- python3 tools/run-game.py performance ...")
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    scripts = [i for i, value in enumerate(command) if Path(value).name == "run-game.py"]
    if len(scripts) != 1 or command[scripts[0] + 1:scripts[0] + 2] != ["performance"]:
        parser.error("launch the existing run-game.py performance runner")
    if "--interrupt-at" in command or "--build" in command:
        parser.error("attachment requires an ordinary launch of a retained host")
    seconds = option(command, "--seconds", 60)
    preparation = option(command, "--preparation-seconds", 3600)
    if not (1 <= seconds <= 300 and 1 <= preparation <= 300):
        parser.error("pass --seconds and --preparation-seconds budgets of at most 300 seconds")
    if not (0 <= args.after_seconds < preparation + seconds and 1 <= args.stall_seconds <= 60):
        parser.error("invalid capture delay or stall duration")
    gdb = shutil.which("gdb")
    if not gdb:
        parser.error("gdb is unavailable")
    os.umask(0o077)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    receipt_path = out / "attachment.json"
    env = dict(os.environ, ZELDA_GUEST_ORDINARY_RX="1")
    start = time.monotonic()
    receipt = dict(controller_pid=os.getpid(), command=command, start_ns=time.monotonic_ns(),
                   cleanup_deadline=start + preparation + seconds + 45,
                   ordinary_rx=True, attached_ns=None, cleanup_escalated=False)
    run = None
    seen = 0
    pending = ""
    counter = None
    updated = start
    with (out / "runner.log").open("x") as log:
        proc = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT,
                                start_new_session=True)
    receipt["runner"] = identity(proc.pid)
    print(f"Owned ordinary runner {proc.pid}; debugger evidence: {out}", flush=True)
    try:
        while proc.poll() is None:
            now = time.monotonic()
            if run is None:
                found = re.search(r"^Run artifacts: (.+)$", (out / "runner.log").read_text(), re.M)
                if found:
                    run = Path(found[1])
                    receipt["run"] = str(run)
                    print(f"Run artifacts: {run}", flush=True)
            if run is not None and (run / "game.err").exists():
                with (run / "game.err").open() as stream:
                    stream.seek(seen)
                    fresh = stream.read()
                    seen = stream.tell()
                complete, _, pending = (pending + fresh).rpartition("\n")
                rows = list(PRESENT.finditer(complete))
                if rows:
                    latest = tuple(map(int, rows[-1].groups()))
                    if counter != latest:
                        counter, updated = latest, now
                    receipt["present_counter"] = counter
                completed = game_completed(receipt)
                if not completed and counter and now - start >= args.after_seconds and now - updated >= args.stall_seconds:
                    manifest = json.loads((run / "run.json").read_text())
                    executable = str(Path(manifest["executable"]["path"]).resolve())
                    candidates = []
                    for root in Path("/proc").iterdir():
                        if not root.name.isdigit():
                            continue
                        try:
                            current = identity(int(root.name))
                            if current["executable"] == executable and descendant(current["pid"], proc.pid):
                                candidates.append(current)
                        except (OSError, ValueError):
                            pass
                    if not candidates or game_completed(receipt):
                        # The host may have exited before its runner has written
                        # result.json or finished profiler post-processing. No
                        # live owned host is an attachment target. Keep the
                        # original bounded cleanup and never widen PID selection.
                        receipt.setdefault("game_absent_observed_ns", time.monotonic_ns())
                    elif len(candidates) != 1:
                        raise RuntimeError(f"expected one owned game process, found {len(candidates)}")
                    else:
                        receipt.update(target=candidates[0], host=manifest["executable"],
                                       native_code=manifest["native_code"], present_counter=counter,
                                       counter_unchanged_seconds=now-updated, attach_requested_ns=time.monotonic_ns())
                        receipt_path.write_text(json.dumps(receipt, indent=2) + "\n")
                        print(f"Present counter unchanged for {now-updated:.1f}s; attaching owned PID {candidates[0]['pid']}", flush=True)
                        script = (f"import sys; sys.path.insert(0, {str(Path(__file__).resolve().parent)!r}); "
                                  f"import run_gdb_attach; run_gdb_attach.capture({str(receipt_path)!r})")
                        with (out / "gdb.txt").open("x") as output:
                            os.dup2(output.fileno(), 1)
                            os.dup2(output.fileno(), 2)
                        os.execv(gdb, [gdb, "-q", "-nx", "-batch", "-ex", "set pagination off",
                                      "-ex", "set confirm off", "-ex", "set debuginfod enabled off",
                                      "-ex", "set print thread-events off", "-ex", "python " + script])
            if now >= receipt["cleanup_deadline"]:
                raise RuntimeError("ordinary runner exceeded its bounded cleanup deadline")
            time.sleep(0.4)
        receipt["runner_exit"] = proc.returncode
        return proc.returncode
    finally:
        if proc.poll() is None:
            receipt["runner_exit"] = reap(receipt)
        game_completed(receipt)
        receipt["completed_ns"] = time.monotonic_ns()
        receipt_path.write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    sys.exit(main())
