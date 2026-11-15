#!/usr/bin/env python3
"""Recover one proven return slot from the existing 214215 CPU profile.

This is deliberately specific to the recorded binary and libc. It does not
scan stacks or start an inferior. The private perf.data and host stay on the
machine. Output contains code return addresses, timestamps, and symbolisation.
"""
import argparse
import collections
import hashlib
import json
import re
import struct
import subprocess
from pathlib import Path

HOST_SHA = "74187718974aec16486131e7ab5f3358cdbaafdea8c9d1d48ab726bbb6675174"
HOST_BUILD = "354a7f2a35c319d6df2e284c4c088c526601f30d"
LIBC_BUILD = "d320029ad1a23be2f4bce117fd321cbd23a2014b"
HOST_BASE = 0x561CE3029000
LIBC_BASE = 0x7F4855600000
COPY_LO, COPY_HI = LIBC_BASE + 0x176520, LIBC_BASE + 0x176551


def command(args):
    return subprocess.run(args, text=True, capture_output=True, check=True).stdout


def samples(path):
    data = path.read_bytes()
    magic, _, attr_size, attrs, attrs_size, start, length = struct.unpack_from("<8sQQQQQQ", data)
    assert magic == b"PERFILE2" and attr_size == 160 and attrs_size == 320
    assert struct.unpack_from("<Q", data, attrs + 24)[0] == 0x13127
    mask = struct.unpack_from("<Q", data, attrs + 80)[0]
    registers = [i for i in range(64) if mask >> i & 1]
    assert registers == list(range(12)) + list(range(16, 24))
    position = start
    count = 0
    recovered = []
    while position < start + length:
        kind, _, size = struct.unpack_from("<IHH", data, position)
        assert size >= 8
        if kind == 9:
            cursor = position + 8
            _, ip = struct.unpack_from("<QQ", data, cursor)
            cursor += 16
            _, tid = struct.unpack_from("<II", data, cursor)
            cursor += 8
            timestamp, _, chain_length = struct.unpack_from("<QQQ", data, cursor)
            cursor += 24 + 8 * chain_length
            assert struct.unpack_from("<Q", data, cursor)[0] == 2
            cursor += 8
            regs = struct.unpack_from("<" + "Q" * len(registers), data, cursor)
            cursor += 8 * len(registers)
            assert regs[registers.index(8)] == ip
            stack_length = struct.unpack_from("<Q", data, cursor)[0]
            cursor += 8
            stack_start = cursor
            cursor += stack_length
            dynamic_length = struct.unpack_from("<Q", data, cursor)[0] if stack_length else 0
            cursor += 8 if stack_length else 0
            assert cursor == position + size
            count += 1
            if COPY_LO <= ip <= COPY_HI:
                assert stack_length >= 8 and dynamic_length >= 8
                # Proven leaf assembly never changes RSP. This is the only slot read.
                return_address = struct.unpack_from("<Q", data, stack_start)[0]
                recovered.append({"tid": tid, "time_ns": timestamp,
                                  "ip": hex(ip), "return_address": hex(return_address)})
        position += size
    assert position == start + length and count == 1052
    return count, recovered


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--perf", required=True, type=Path)
    parser.add_argument("--host", required=True, type=Path)
    parser.add_argument("--libc", default=Path("/usr/lib/libc.so.6"), type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    host = args.host.read_bytes()
    assert hashlib.sha256(host).hexdigest() == HOST_SHA
    assert HOST_BUILD in command(["readelf", "-n", str(args.host)])
    assert LIBC_BUILD in command(["readelf", "-n", str(args.libc)])
    buildids = command(["perf", "buildid-list", "-i", str(args.perf)])
    assert HOST_BUILD in buildids and LIBC_BUILD in buildids
    disassembly = command(["objdump", "-d", "--disassemble=__memcpy_avx_unaligned_erms", str(args.libc)])
    instructions = [line for line in disassembly.splitlines() if re.match(r"^\s*[0-9a-f]+:", line)]
    assert len(instructions) == 400
    assert not any(re.search(r"\b(?:push|pop|call|enter|leave)\b|%[re]sp", line) for line in instructions)
    assert "176520:" in disassembly and "176551:" in disassembly
    maps = command(["perf", "script", "-i", str(args.perf), "--show-mmap-events", "-G"])
    assert f"[0x561ce3337000(0xa5c000) @ 0x30d000 <{HOST_BUILD}>]: r-xp" in maps
    assert f"[0x7f4855624000(0x17b000) @ 0x24000 <{LIBC_BUILD}>]: r-xp" in maps
    phoff = struct.unpack_from("<Q", host, 32)[0]
    phsize, phnum = struct.unpack_from("<HH", host, 54)
    segments = [struct.unpack_from("<IIQQQQQQ", host, phoff + i * phsize) for i in range(phnum)]
    segment = next(p for p in segments if p[0] == 1 and p[1] & 1 and p[2] & ~4095 == 0x30D000)
    assert 0x561CE3337000 - (segment[3] & ~4095) == HOST_BASE
    total, rows = samples(args.perf)
    callers = {}
    for address in sorted({int(row["return_address"], 16) for row in rows}):
        if 0x561CE3337000 <= address < 0x561CE3D93000:
            binary, relative = args.host, address - HOST_BASE
        elif 0x7F4855624000 <= address < 0x7F485579F000:
            binary, relative = args.libc, address - LIBC_BASE
        else:
            raise ValueError("Return lies outside the verified executable mappings")
        lines = command(["addr2line", "-f", "-C", "-i", "-e", str(binary), hex(relative - 1)]).splitlines()
        callers[hex(address)] = {"elf_return_address": hex(relative), "binary": binary.name,
                                 "frames": [{"function": lines[i], "location": lines[i + 1]}
                                            for i in range(0, len(lines) - 1, 2)]}
    for row in rows:
        row["caller"] = callers[row["return_address"]]
    result = {"host_sha256": HOST_SHA, "host_build_id": HOST_BUILD, "libc_build_id": LIBC_BUILD,
              "samples_total": total, "copy_samples": rows,
              "method": "One exact saved return at recorded RSP. Complete matching libc leaf has no stack adjustment or calls. ELF program headers and recorded MMAP2 establish load biases. No arbitrary stack scan.",
              "limitations": "Selected forward loop only. Sample counts are not copy wall time or byte traffic. Unknown nearest-symbol labels without source remain unresolved. Private stack data is not exported."}
    args.out.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"output": str(args.out), "copy_samples": len(rows),
                      "by_tid": dict(collections.Counter(row["tid"] for row in rows))}))


if __name__ == "__main__":
    main()
