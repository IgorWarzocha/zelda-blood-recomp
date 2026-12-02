#!/usr/bin/env python3
"""Record the verified private Gamescope output of an already running Zelda host."""

import argparse
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[2]
FRAME = re.compile(r"last-message = chain .*?pts: ([\d:.]+), duration: .*?, offset: (\d+),")


def owned_node(owner):
    objects = json.loads(subprocess.check_output(["pw-dump"], text=True))
    clients = {
        obj["id"]
        for obj in objects
        if obj["type"] == "PipeWire:Interface:Client"
        and obj["info"]["props"].get("pipewire.sec.pid") == owner
    }
    nodes = [
        (obj["id"], props["object.serial"])
        for obj in objects
        if obj["type"] == "PipeWire:Interface:Node"
        and (props := obj["info"]["props"]).get("media.class") == "Video/Source"
        and props.get("client.id") in clients
    ]
    if len(nodes) != 1:
        raise ValueError(f"expected one Video/Source owned by Gamescope PID {owner}; got {nodes}")
    return nodes[0]


def capture(owner, output, seconds):
    node, serial = owned_node(owner)
    # No videorate, leaky queue, display portal, or periodic screenshot. The
    # raw BGR sink keeps the RGB channels lossless and needs no encoder.
    command = [
        "timeout", "--signal=INT", "--kill-after=5s", f"{seconds}s",
        "gst-launch-1.0", "-e", "-v", "pipewiresrc",
        f"path={node}", f"target-object={serial}",
        "stream-properties=props,node.dont-fallback=(boolean)true",
        "do-timestamp=true", "provide-clock=false", "keepalive-time=0",
        "on-disconnect=eos", "min-buffers=4",
        "!", "video/x-raw,format=BGRx", "!", "identity", "silent=false",
        "!", "videoconvert", "!", "video/x-raw,format=BGR",
        "!", "matroskamux", "offset-to-zero=true",
        "!", "filesink", f"location={output}", "sync=false",
    ]
    log = output.with_suffix(".gst.log")
    with log.open("x") as file:
        # Reserve the output without clobbering any existing take.
        with output.open("xb"):
            pass
        print(
            f"gamescope_pid={owner} node={node} object_serial={serial} "
            f"monotonic_ns_before_launch={time.monotonic_ns()}",
            file=file, flush=True,
        )
        status = subprocess.run(command, stdout=file, stderr=subprocess.STDOUT).returncode
        print(f"gst_rc={status} monotonic_ns_after_exit={time.monotonic_ns()}", file=file)
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-count_packets",
        "-show_entries", "stream=codec_name,width,height,nb_read_packets:format=duration,size",
        "-of", "json", str(output),
    ], text=True)
    result = json.loads(probe)
    packets = int(result["streams"][0].get("nb_read_packets", 0)) if result["streams"] else 0
    sequence = [int(match[2]) for match in FRAME.finditer(log.read_text())]
    gaps = sum(next_ != current + 1 for current, next_ in zip(sequence, sequence[1:]))
    result.update(pipewire_buffers=len(sequence), pipewire_sequence_gaps=gaps, source_log=str(log))
    print(json.dumps(result, indent=2))
    if status not in (0, 124) or not sequence or packets != len(sequence) or gaps:
        raise ValueError(f"incomplete stream, see {log}")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="PTS in the .gst.log are receiver times; offsets count Gamescope "
        "capture buffers, not guest presents. Capture can coalesce commits.",
    )
    parser.add_argument("host_pid", type=int, help="exact active host PID of the authorized run")
    parser.add_argument("output_mkv", type=Path, help="new path beneath build/diagnostics/")
    parser.add_argument("--seconds", type=float, default=6.0, help="capture duration (default: 6)")
    args = parser.parse_args()
    if not math.isfinite(args.seconds) or args.seconds <= 0:
        parser.error("--seconds must be finite and positive")
    output = args.output_mkv.resolve()
    if output.suffix != ".mkv" or not output.is_relative_to(ROOT / "build/diagnostics"):
        parser.error("output must be an .mkv beneath build/diagnostics/")
    if output.exists() or output.with_suffix(".gst.log").exists():
        parser.error("output or sidecar already exists")
    for tool in ("pw-dump", "gst-launch-1.0", "ffprobe", "timeout"):
        if not shutil.which(tool):
            parser.error(f"{tool} not found")
    # run-game's private display is 1080p75. Reserve budget for raw BGR.
    if shutil.disk_usage(output.parent).free < 1920 * 1080 * 3 * 75 * args.seconds + 16_000_000:
        parser.error("not enough free space for the requested raw 1080p75 capture")

    sys.path.insert(0, str(ROOT / "tools"))
    from run_gamescope import display

    os.umask(0o077)
    try:
        capture(display(args.host_pid)["compositor_pid"], output, args.seconds)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"capture failed: {exc}\n")


if __name__ == "__main__":
    main()
