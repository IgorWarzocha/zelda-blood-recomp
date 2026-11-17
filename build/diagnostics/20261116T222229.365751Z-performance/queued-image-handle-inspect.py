#!/usr/bin/env python3
"""Inspect one authenticated real fragment; no invented queued values or GPU work."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import resource
import struct
import subprocess
import time

SOURCE = "7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f"
ORIGINAL = "82c7b6a87fed223bc5d79854cb098440a3ecb63df966491301b808e8c610c113"
ORIGINAL_SHA = "7fbcf363fdab1852b99db2a2f38a1e3a03687fe63869298090a94609981bf281"
EXPECTED = {1968: 1312, 1984: 1280, 2000: 1296, 2144: 1280,
            2160: 1312, 5536: 1312, 5552: 1280}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def section(text, label, opener="[", closer="]"):
    at = text.index(label) + len(label)
    start = text.index(opener, at)
    depth = 0
    for end in range(start, len(text)):
        depth += (text[end] == opener) - (text[end] == closer)
        if depth == 0:
            return text[start + 1:end]
    raise ValueError("incomplete inspector section")


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (1 << 30, 1 << 30))
    resource.setrlimit(resource.RLIMIT_CPU, (50, 50))
    resource.setrlimit(resource.RLIMIT_FSIZE, (16 << 20, 16 << 20))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--analyzer", required=True, type=Path)
    parser.add_argument("--source-root", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--runtime-source", required=True)
    args = parser.parse_args()
    started = time.monotonic()
    args.output.mkdir(parents=True, exist_ok=True)
    origin = (args.source_root / "native-direct" / (SOURCE + ".origin")).read_bytes()
    assert len(origin) == 136 and origin[:8] == b"TKNDIR02"
    assert origin[8:40].hex() == SOURCE and origin[40:72].hex() == ORIGINAL
    assert digest(origin[:104]) == origin[104:].hex()
    original = (args.source_root / "originals" / (ORIGINAL + ".source")).read_bytes()
    assert digest(original) == ORIGINAL_SHA and original[:8] == b"TKNOR001"
    assert digest(original[:-32]) == original[-32:].hex()
    control_n, code_n, task_n, _ = struct.unpack_from("<QQQQ", original, 40)
    assert len(original) == 72 + control_n + code_n + task_n + 32
    assert task_n == 0 and control_n == 224 and code_n == 9728
    # Private actual inputs stay beside this local run; never publish these files.
    private = args.output / "private-source"
    private.mkdir(mode=0o700, exist_ok=True)
    control = private / "control.bin"
    code = private / "code.bin"
    control.write_bytes(original[72:72 + control_n])
    code.write_bytes(original[72 + control_n:72 + control_n + code_n])
    command = [str(args.analyzer.resolve()), "inspect", str(control.resolve()), str(code.resolve())]
    full_output = args.output / "inspection.txt"
    full_error = args.output / "inspection.err"
    exit_code, failure = None, None
    with full_output.open("wb") as stdout, full_error.open("wb") as stderr:
        try:
            process = subprocess.run(command, stdout=stdout, stderr=stderr, timeout=55, preexec_fn=limits)
            exit_code = process.returncode
        except subprocess.TimeoutExpired:
            failure = "analyzer exceeded 55-second wall limit"
    inspected = full_output.read_text(errors="replace")
    rows = {}
    if exit_code == 0:
        selected = section(inspected, "image_handle_sources:")
        offset = 0
        while True:
            at = selected.find("ImageHandleSource", offset)
            if at < 0:
                break
            entry = section(selected[at:], "ImageHandleSource", "{", "}")
            consumer = int(re.search(r"instruction:\s*(\d+)", entry).group(1))
            loaded = re.search(r"Loaded\(\s*GlobalRoot\s*\{\s*instruction:\s*(\d+)", entry)
            value = int(loaded.group(1)) if loaded else None
            assert consumer not in rows or rows[consumer] == value, "conflicting source facts"
            rows[consumer] = value
            offset = at + len("ImageHandleSource") + len(entry) + 2
    report = {
        "schema": 1, "runtime_source": args.runtime_source,
        "analyzer_sha256": digest(args.analyzer.read_bytes()),
        "source": SOURCE, "original": ORIGINAL, "original_file_sha256": ORIGINAL_SHA,
        "exit_code": exit_code, "failure": failure, "elapsed_ms": round((time.monotonic() - started) * 1000, 3),
        "inspection_sha256": digest(inspected.encode()),
        "expected_consumer_to_load": EXPECTED, "observed_consumer_to_load": rows,
        "passed": exit_code == 0 and rows == EXPECTED,
        "limits": {"seconds": 55, "address_space_bytes": 1 << 30, "output_file_bytes": 16 << 20},
        "scope": "Actual immutable source dataflow only; queued values, GPU activation and forest progress unvalidated.",
    }
    (args.output / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
