"""Isolated accelerated display for profiling, never physical scanout evidence."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import time


def driver_trace_env(name):
    return name == "RADV_DEBUG" or name.startswith((
        "MESA_VK_TRACE", "RADV_THREAD_TRACE", "RADV_CACHE_COUNTERS",
        "RADV_SPM_", "ZELDA_RGP_PIPELINE_MAP"))


def wrap(command, env, out, visible=False, *, debugger=False):
    env.pop("GAMESCOPE_WAYLAND_DISPLAY", None)
    if visible:
        if not env.get("WAYLAND_DISPLAY"):
            raise ValueError("visible Gamescope needs the desktop Wayland session")
        # Match only this runner's outer window in Hyprland, not Steam Gamescope.
        env.update(SDL_VIDEODRIVER="wayland", SDL_VIDEO_WAYLAND_WMCLASS="zelda-rust-recomp")
    else:
        # No outer desktop socket: headless failure must not open a desktop window.
        for name in ("DISPLAY", "WAYLAND_DISPLAY", "HYPRLAND_INSTANCE_SIGNATURE"):
            env.pop(name, None)
    # Driver tracing belongs to the game. A traced compositor consumes the same
    # trigger and can produce a profile containing none of the guest workload.
    tracing = [f"{name}={env.pop(name)}" for name in list(env) if driver_trace_env(name)]
    return ["gamescope", "--backend", "sdl" if visible else "headless", "--expose-wayland",
            "-w", "1920", "-h", "1080", "-W", "1920", "-H", "1080",
            "-r", "75", "-o", "75", "--", "env", "SDL_VIDEO_DRIVER=wayland", *tracing,
            sys.executable, str(Path(__file__).resolve()), str(out / "display-child-exit.txt"),
            "debugger" if debugger else "game", *command]


def exit_code(out, compositor):
    receipt = out / "display-child-exit.txt"
    child, error = None, None
    try:
        child = int(receipt.read_text().strip())
        if not -64 <= child <= 255:
            raise ValueError(f"invalid child return code {child}")
    except (OSError, ValueError) as problem:
        error = str(problem)
        print(f"Private compositor lacks a valid game-process exit receipt: {error}",
              file=sys.stderr)
    # Preserve both real wait results. A requested stop cannot substitute the
    # compositor's success or TERM status for the missing game child result.
    (out / "display-result.json").write_text(json.dumps(
        dict(child_exit=child, compositor_exit=compositor, receipt_error=error), indent=2))
    return 1 if error else child or compositor


def display(pid):
    env = dict(row.split(b"=", 1) for row in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0") if b"=" in row)
    name = os.fsdecode(env.get(b"GAMESCOPE_WAYLAND_DISPLAY", b""))
    runtime = os.fsdecode(env.get(b"XDG_RUNTIME_DIR", b""))
    if not re.fullmatch(r"gamescope-\d+", name) or not os.path.isabs(runtime):
        raise ValueError("owned host lacks its private Gamescope socket")
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(1)
        peer.connect(str(Path(runtime) / name))
        owner, uid, _ = struct.unpack("3i", peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
    parent = pid
    while parent > 1 and parent != owner:
        parent = int(Path(f"/proc/{parent}/stat").read_text().rsplit(")", 1)[1].split()[1])
    if parent != owner or uid != os.getuid() or Path(f"/proc/{owner}/exe").resolve().name != "gamescope":
        raise ValueError("capture compositor is not the game's own ancestor")
    return dict(pid=pid, compositor_pid=owner, socket=name, runtime=runtime)


def capture(display, path, stderr):
    env = os.environ | {"XDG_RUNTIME_DIR": display["runtime"], "GAMESCOPE_WAYLAND_DISPLAY": display["socket"]}
    result = subprocess.run(["gamescopectl", "screenshot", str(path.resolve())],
                            stdout=subprocess.DEVNULL, stderr=stderr, env=env, timeout=4)
    if result.returncode:
        return result.returncode
    # The control command can return before the compositor's PNG writer.
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            with path.open("rb") as image:
                image.seek(-12, os.SEEK_END)
                if image.read() == bytes.fromhex("0000000049454e44ae426082"):
                    return 0
        except OSError:
            pass
        time.sleep(.03)
    return 1


if __name__ == "__main__":
    # Gamescope can return zero when its primary child fails.
    path, mode, *command = sys.argv[1:]
    receipt = Path(path)
    with ExitStack() as logs:
        if mode == "game":
            # The compositor is a different writer. Its log calls can split
            # a Rust diagnostic between formatted fields on inherited stderr.
            stdout = logs.enter_context(receipt.with_name("game.out").open("xb"))
            stderr = logs.enter_context(receipt.with_name("game.err").open("xb"))
        elif mode == "debugger":
            # GDB already redirects the inferior in its run command.
            stdout = stderr = None
        else:
            raise ValueError(f"unknown display child log mode: {mode}")
        child = subprocess.run(command, stdout=stdout, stderr=stderr)
    pending = receipt.with_suffix(".pending")
    pending.write_text(f"{child.returncode}\n")
    pending.replace(receipt)
    sys.exit(child.returncode if child.returncode >= 0 else 128 - child.returncode)
