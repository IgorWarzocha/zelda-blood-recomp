#!/usr/bin/env python3
"""Build once and compare real-RomFS seed/warm discovery within 60 seconds."""
import argparse
import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]


def selected(path):
    # Match host/content.rs; byte equality with the game's inventory gates both passes.
    return (
        (path.startswith(("Shader/", "Layout2Shader/"))
         and path.endswith((".zs", ".bfsha", ".bnsh", ".sarc", ".sharcb")))
        or (path.startswith("Lib/") and path.endswith(".sarc.zs"))
        or path.endswith((".blarc.zs", ".blarc", ".vsetb.byml.zs", ".esetb.zs"))
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("romfs", type=Path)
    parser.add_argument("source_root", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    start = time.monotonic()
    args.output.mkdir(parents=True, exist_ok=False)
    manifest = json.loads((args.romfs / "index.json").read_text())
    image = args.romfs / "romfs.bin"
    if manifest["status"] != "pass" or manifest["romfs_size"] != image.stat().st_size:
        raise ValueError("actual prepared RomFS manifest/image mismatch")
    rows = sorted((row for row in manifest["files"] if selected(row["path"])),
                  key=lambda row: row["path"])
    dictionaries = [row for row in manifest["files"] if row["path"] == "Pack/ZsDic.pack.zs"]
    capture = args.output / "actual-archive-ranges.bin"
    with capture.open("wb") as out:
        out.write(b"TKACAP01" + struct.pack("<I", len(rows) + len(dictionaries)))
        for row in dictionaries + rows:
            name = row["path"].encode()
            out.write(struct.pack("<I", len(name)) + name
                      + struct.pack("<QQ", row["offset"], row["size"]))

    def run(command, name):
        remaining = 60 - (time.monotonic() - start)
        if remaining <= 0:
            raise TimeoutError("60-second total inventory budget exhausted")
        with (args.output / (name + ".out")).open("w") as stdout, \
             (args.output / (name + ".err")).open("w") as stderr:
            process = subprocess.Popen(command, cwd=ROOT, stdout=stdout, stderr=stderr,
                                       start_new_session=True)
            try:
                code = process.wait(timeout=remaining)
            except BaseException:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                raise
            if code:
                raise subprocess.CalledProcessError(code, command)

    run(["cargo", "build", "--release", "-p", "shader", "--bin", "native-inventory",
         "--offline", "--locked"], "build")
    run([str(ROOT / "target/release/native-inventory"), str(image.resolve()),
         str(capture.resolve()), str(args.source_root.resolve())], "comparison")
    stats = re.findall(r"archive inventory cache hits=(\d+) rebuilt=(\d+)",
                       (args.output / "comparison.err").read_text())
    if stats != [("0", str(len(rows))), (str(len(rows)), "0")]:
        raise ValueError(f"expected one cold seed and one entirely reused warm pass; got {stats}")
    result = dict(archives=len(rows), elapsed_s=time.monotonic() - start,
                  inventory_equal=True, warm_parse_and_original_persistence="SKIPPED",
                  gpu="NOT_RUN", gameplay="NOT_CHECKED")
    (args.output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print((args.output / "comparison.out").read_text(), end="")
    print(json.dumps(result))


if __name__ == "__main__":
    try:
        main()
    except (subprocess.TimeoutExpired, TimeoutError) as error:
        raise SystemExit(f"inventory total budget exhausted; no automatic retry: {error}")
