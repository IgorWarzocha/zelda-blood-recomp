#!/usr/bin/env python3
"""Real-game runner: --build, performance (60s), or load (spam A under GDB)."""
import argparse
import datetime
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def window(pid):
    result = subprocess.run(["hyprctl", "-j", "clients"], capture_output=True, text=True)
    if result.returncode:
        return None
    matches = [w for w in json.loads(result.stdout)
               if w["class"] == "zelda-rust-recomp" and w["pid"] == pid and w["mapped"]]
    return matches[0] if len(matches) == 1 else None


def descendant(pid, parent):
    try:
        while pid > 1:
            if pid == parent:
                return True
            fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            pid = int(fields[1])
    except (OSError, ValueError):
        pass
    return False


def game_pid(parent):
    result = subprocess.run(["pgrep", "-f", "^" + str(ROOT / "target/release/host") + " "],
                            capture_output=True, text=True)
    return next((int(p) for p in result.stdout.split() if descendant(int(p), parent)), None)


def key(w, down, log):
    command = ('hl.dsp.send_key_state({mods="",key="e",state="' +
               ("down" if down else "up") + '",window="address:' + w["address"] + '"})')
    result = subprocess.run(["hyprctl", "dispatch", command], capture_output=True, text=True)
    if result.returncode:
        log.write(f"input failed rc={result.returncode}: {result.stdout} {result.stderr}\n")
        log.flush()
    return result.returncode == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("performance", "load"))
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--watch-address", type=lambda value: int(value, 0),
                        help="load mode: log hardware write-watchpoint hits at this guest address")
    parser.add_argument("--seconds", type=int, help="default: performance 60, load 180")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    args = parser.parse_args()
    seconds = args.seconds if args.seconds is not None else (60 if args.mode == "performance" else 180)
    if seconds < 1:
        parser.error("--seconds must be positive")
    if args.watch_address is not None and (args.mode != "load" or args.watch_address <= 0):
        parser.error("--watch-address requires load mode and a positive address")
    os.chdir(ROOT)
    os.umask(0o077)
    for tool in ("hyprctl", "grim", "pgrep", "systemd-run", *( ["gdb"] if args.mode == "load" else [])):
        if not shutil.which(tool):
            parser.error(f"required tool unavailable: {tool}")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "build/diagnostics" / (stamp + "-" + args.mode)
    out.mkdir(parents=True)
    print(f"Run artifacts: {out}", flush=True)
    env = os.environ.copy()
    if args.build:
        build_env = env.copy()
        for name in ("C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"):
            build_env.pop(name, None)
        build_env.update(CARGO_BUILD_JOBS="2", CARGO_PROFILE_RELEASE_DEBUG="2")
        with (out / "build.log").open("x") as log:
            subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "-p", "host"],
                           env=build_env, stdout=log, stderr=subprocess.STDOUT, check=True)
    command = [str(ROOT / "target/release/host"), str(args.game_root / "oot-update/exefs"),
               str(args.game_root / "oot-update/romfs"), str(args.game_root / "fsr411"),
               "--translator", "build/xlate/totk_xlate", "--profile", "build/profile-rust"]
    for name in ("RESIDENT_TEXTURE_TRANSFER", "UNGATED_CORES", "BATCH_CHECKPOINTS", "C_TEXTURE_FENCE_POLICY"):
        env["ZELDA_EXPERIMENT_" + name] = "1"
    env["ZELDA_RUN_LIMIT_MS"] = str(seconds * 1000)
    if args.mode == "performance":
        env.update(ZELDA_GPU_OPERATION_PROFILE="1", ZELDA_GPU_MEMORY_AUDIT="1",
                   ZELDA_VIDEO_AUDIT_PATH=str(out / "video.txt"),
                   ZELDA_VIDEO_AUDIT_AFTER_MS=str(max(0, seconds - 20) * 1000))
    else:
        # Batch GDB captures the live fault before the process/core can disappear.
        watch = []
        if args.watch_address is not None:
            watch_file = out / "watch.gdb"
            watch_file.write_text(
                "set language c\n"
                f"watch -location *(unsigned long long*){args.watch_address:#x}\n"
                "commands\nsilent\nprintf \"GUEST RECORD WRITE\\n\"\n"
                "info registers\nbt 16\ncontinue\nend\n")
            watch = ["source " + str(watch_file)]
        commands = ["set pagination off", "set confirm off", "set debuginfod enabled off",
                    "set print thread-events off", "handle SIGPIPE nostop noprint pass",
                    *watch,
                    "run " + shlex.join(command[1:]) + " >" + shlex.quote(str(out / "game.out")) +
                    " 2>" + shlex.quote(str(out / "game.err")),
                    "info registers", "x/24i $pc-32", "bt full", "thread apply all bt",
                    "info proc mappings", "set language c", "x/128gx $rbx",
                    "set $g28=*(unsigned long long*)($rbx+0xe0)",
                    "set $g29=*(unsigned long long*)($rbx+0xe8)",
                    "x/64gx $g28-0x100", "x/64gx $g29-0x100",
                    "dump binary memory " + str(out / "cpu-candidate.bin") + " $rbx $rbx+1024",
                    "dump binary memory " + str(out / "x28-candidate.bin") + " $g28-4096 $g28+4096",
                    "dump binary memory " + str(out / "x29-candidate.bin") + " $g29-4096 $g29+4096",
                    "set $object24=*(unsigned long long*)($g29-24)",
                    "set $object8=*(unsigned long long*)($g29-8)",
                    "x/128gx $object24", "x/128gx $object8",
                    "dump binary memory " + str(out / "object24-candidate.bin") + " $object24 $object24+1024",
                    "dump binary memory " + str(out / "object8-candidate.bin") + " $object8 $object8+1024"]
        # Raw RBX/guest candidates are evidence only, not an assumption about a new fault's ABI.
        command = ["gdb", "-q", "-batch", *sum((["-ex", c] for c in commands), []), command[0]]
    manifest = dict(mode=args.mode, seconds=seconds, command=command,
                    revision=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    dirty=subprocess.check_output(["git", "status", "--short"], text=True),
                    flags={k: v for k, v in env.items() if k.startswith("ZELDA_")})
    (out / "run.json").write_text(json.dumps(manifest, indent=2))
    scoped = ["systemd-run", "--user", "--scope", "-p", "MemoryMax=12G", "-p", "MemorySwapMax=0", *command]
    with (out / ("gdb.txt" if args.mode == "load" else "game.out")).open("x") as stdout, \
         (out / ("runner.err" if args.mode == "load" else "game.err")).open("x") as stderr, (out / "input.log").open("x") as inputs:
        proc = subprocess.Popen(scoped, env=env, stdout=stdout,
                                stderr=subprocess.STDOUT if args.mode == "load" else stderr,
                                start_new_session=True)
        start = time.monotonic()
        pid, held, last_window = None, False, None
        captures = set()
        try:
            while proc.poll() is None:
                elapsed = time.monotonic() - start
                if elapsed > seconds + 30:
                    raise TimeoutError("runner exceeded game limit plus 30s debugger allowance")
                pid = pid or game_pid(proc.pid)
                w = window(pid) if pid else None
                if w:
                    last_window = w
                    if args.mode == "load":
                        held = not held
                        key(w, held, inputs)
                    marks = (10, max(10, seconds - 20), seconds - 1) if args.mode == "performance" else range(10, seconds, 10)
                    for mark in marks:
                        if elapsed >= mark and mark not in captures:
                            captures.add(mark)
                            subprocess.run(["grim", "-T", str(w["stableId"]), str(out / f"window-{mark}.png")],
                                           stdout=subprocess.DEVNULL, stderr=stderr, timeout=4)
                            (out / f"window-{mark}.json").write_text(json.dumps(
                                dict(elapsed=elapsed, window=w, scope="exact game only"), indent=2))
                            print(f"{elapsed:.0f}s: captured game window; " +
                                  ("spamming A" if args.mode == "load" else "measuring movie cadence"), flush=True)
                time.sleep(0.4)
        finally:
            if held and last_window and window(pid):
                key(last_window, False, inputs)
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
        (out / "exit.txt").write_text(str(proc.returncode) + "\n")
    video = out / "video.txt"
    if video.exists():
        samples = [tuple(map(int, m)) for m in re.findall(
            r"t_us=(\d+) operation=read_nv12_two_plane_copy .*? sequence=(\d+)", video.read_text())]
        if len(samples) > 1 and samples[-1][0] > samples[0][0]:
            fps = (samples[-1][1] - samples[0][1]) * 1e6 / (samples[-1][0] - samples[0][0])
            print(f"Sustained movie cadence: {fps:.3f} frames/s (NOT gameplay FPS)")
    debugger = (out / "gdb.txt").read_text() if args.mode == "load" else ""
    fault = re.search(r'received signal (SIG\w+)', debugger)
    outcome = "crash: " + fault[1] if fault else "run ended; gameplay acceptance not established"
    (out / "result.json").write_text(json.dumps(dict(
        runner_exit=proc.returncode, outcome=outcome, gameplay_verified=False), indent=2))
    print(f"{outcome}; runner exit {proc.returncode}; artifacts: {out}")
    return 1 if fault else (0 if proc.returncode in (0, 124) else proc.returncode)


if __name__ == "__main__":
    sys.exit(main())
