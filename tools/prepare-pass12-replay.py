#!/usr/bin/env python3
"""Prepare an Echora simulator input from one completed native PASS12 receipt.

No replay is run. Missing physical bytes, unsupported bindings and mismatched
artifacts fail before any output directory is published.
"""
import argparse
import json
import os
from pathlib import Path
import re
import struct
import sys

sys.dont_write_bytecode = True
from shader_scan_formats import HEX, artifact_payload, origin_link, source_record, validate_native

SOURCE = "d55ebdbe35126662b3c640fda420c450a150ab7211f7cdfb3f572bee7550d589"
LIMIT = 32 << 20


def inputs(directory):
    fields, specs, rows = {}, {}, []
    manifest = directory / "receipt.tsv"
    if not 0 < manifest.stat().st_size <= 128 << 10:
        raise ValueError("receipt extent")
    total = 0
    for line in manifest.read_text().splitlines():
        key, *values = line.split("\t")
        if key == "row":
            phase, bda, size, guest, offset, allocation, filename = values
            index = len(rows)
            if index >= 512 or filename != f"range-{index}.bin":
                raise ValueError("receipt row filename or count")
            length = int(size)
            total += length
            path = directory / filename
            start = int(bda, 16)
            if (length <= 0 or length % 4 or total > LIMIT or path.is_symlink()
                    or path.stat().st_size != length or not 0 < start <= (1 << 64) - length):
                raise ValueError("missing, invalid or truncated physical range")
            rows.append((phase, start, guest, path.read_bytes(), int(offset, 16), int(allocation, 16)))
        elif key == "spec":
            index, value = map(int, values)
            if index in specs or not (0 <= index < 1 << 32 and 0 <= value < 1 << 32):
                raise ValueError("invalid specialization")
            specs[index] = value
        else:
            if key in fields:
                raise ValueError("duplicate receipt field")
            fields[key] = values
    if fields["version"] != ["1"] or fields["source"] != [SOURCE]:
        raise ValueError("not a native PASS12 receipt")
    fp, = fields["artifact"]
    if not HEX.fullmatch(fp):
        raise ValueError("invalid artifact fingerprint")
    push_file = directory / "push.bin"
    if push_file.is_symlink() or push_file.stat().st_size != 64:
        raise ValueError("missing exact native push bytes")
    push = push_file.read_bytes()
    grid, = [data for phase, _, _, data, *_ in rows if phase == "grid"]
    (driver_address, driver), = [(start, data) for phase, start, _, data, *_ in rows
                                if phase == "driver-grid"]
    if grid != driver:
        raise ValueError("dispatch grid and shader C0 patch differ")
    x, y, z = struct.unpack("<3I", grid)
    if not 0 < x <= 4096 or (y, z) != (1, 1):
        raise ValueError("unexpected compactor grid")
    if fields["local_size"] != ["32", "1", "1"] or fields["subgroup"] != ["32"]:
        raise ValueError("unexpected compactor workgroup/subgroup")
    memory = []
    for start, data in sorted((start, data) for phase, start, _, data, *_ in rows if phase == "before"):
        if memory:
            base, previous = memory[-1]
            if base + len(previous) > start:
                raise ValueError("noncanonical physical ranges")
            if base + len(previous) == start:
                previous.extend(data)
                continue
        memory.append((start, bytearray(data)))

    def covered(address, length):
        return next((data for start, data in memory
                     if start <= address and address + length <= start + len(data)), None)

    def read(address, length):
        for start, data in memory:
            if start <= address and address + length <= start + len(data):
                return bytes(data[address - start:address - start + length])
        raise ValueError(f"missing admitted physical bytes {address:x}+{length}")

    root, = struct.unpack_from("<Q", push, 40)
    data = read(root, 352)
    abi, spans, image_count = struct.unpack_from("<3I", data)
    ptr = lambda index: struct.unpack_from("<Q", data, index * 4)[0]
    hints, = struct.unpack_from("<I", data, 86 * 4)
    if abi not in (1, 2) or image_count or spans > LIMIT // 32 or hints > LIMIT // 32:
        raise ValueError("unsupported root ABI, image route or directory extent")
    for bank in range(18):
        addr, size = struct.unpack_from("<QI", data, (4 + bank * 4) * 4)
        if addr and size and covered(addr, size) is None:
            raise ValueError(f"missing constant bank {bank}: {addr:x}+{size}")
    c0, c0_bytes = struct.unpack_from("<QI", data, 16)
    if c0 + 4 != driver_address or c0_bytes < 16 or read(driver_address, 12) != grid:
        raise ValueError("driver grid is not the patched C0 input in the replay image")
    if abi == 2:
        # The diagnostic observer exposes the original C0 byte image. Native
        # fixed reads address the exact packed spans compiled for this source.
        words, = map(int, fields["operand-words"])
        if not 88 <= words <= LIMIT // 4:
            raise ValueError("invalid native stage operand extent")
        native = read(root, words * 4)
        previous = 0
        count = sum(name.startswith("c0-span-") for name in fields)
        for i in range(count):
            logical, offset, length = map(int, fields[f"c0-span-{i}"])
            if (logical < previous or offset < 352 or length <= 0
                    or (logical | offset | length) % 4 or logical + length > c0_bytes
                    or offset + length > len(native)
                    or native[offset:offset + length] != read(c0 + logical, length)):
                raise ValueError("native C0 operand differs from its captured logical input")
            previous = logical + length
    writable = []
    for table, count, directory in ((ptr(76), spans, True), (ptr(84), hints, False)):
        if count and not table:
            raise ValueError("missing physical directory/hint pointer")
        if not count:
            continue
        for guest, physical, size, access, _ in struct.iter_unpack("<QQQII", read(table, count * 32)):
            if access and size and (not physical or covered(physical, size) is None):
                raise ValueError(f"missing admitted directory target {physical:x}+{size}")
            if directory and access & 2 and size:
                writable.append((guest, guest + size, physical - guest))

    heads, outputs = {}, {}
    for i, (phase, address, guest, row, physical_offset, allocation) in enumerate(rows):
        if not phase.startswith("after-"):
            continue
        name, slot, offset = phase.split("-")
        if name != "after" or guest == "-" or int(slot) not in range(4, 9):
            raise ValueError("unexpected native output role")
        offset, guest = int(offset, 16), int(guest, 16)
        outputs.setdefault(slot, []).append((offset, guest, address, len(row), f"range-{i}.bin"))
        if offset == 0:
            if slot in heads:
                raise ValueError("duplicate native output head")
            heads[slot] = {"bda": address, "guest": f"{guest:x}",
                           "physical_offset": physical_offset, "allocation": allocation,
                           "native_words": struct.unpack("<3I", row[:12])}
    if set(heads) != set("45678"):
        raise ValueError("missing native output heads")
    for slot, pieces in outputs.items():
        base, length = fields[f"output-{slot}"]
        base, length = int(base, 16), int(length)
        cursor = 0
        for offset, guest, address, size, _ in pieces:
            if offset != cursor or guest != base + offset or covered(address, size) is None:
                raise ValueError(f"invalid output coverage for storage {slot}")
            end = guest
            for start, last, delta in writable:
                if start <= end < last and delta == address - guest:
                    end = min(last, guest + size)
                    if end == guest + size:
                        break
            if end != guest + size:
                raise ValueError(f"output {slot} does not name its shader-visible writable bytes")
            cursor += size
        if cursor != length:
            raise ValueError(f"incomplete post-dispatch output {slot}")
    return push, (x, y, z), specs, memory, heads, outputs, fields


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("source_root", type=Path, help="native-source with original and typed store")
    parser.add_argument("artifact", type=Path, help="exact installed typed .spv-cache record")
    parser.add_argument("out", type=Path, help="fresh private simulator input directory")
    args = parser.parse_args()
    try:
        push, grid, specs, memory, heads, outputs, fields = inputs(args.capture)
        original, task = origin_link(args.source_root, SOURCE)
        validate_native(source_record(args.source_root, original), SOURCE, task)
        payload, stage, spv, _ = artifact_payload(args.artifact)
        if stage != 5 or payload[:32].hex() != fields["artifact"][0]:
            raise ValueError("artifact does not match the actual entered dispatch")
        os.umask(0o077)
        args.out.mkdir(mode=0o700)
        (args.out / "push.bin").write_bytes(push)
        (args.out / "program.spv").write_bytes(spv)
        for start, data in memory:
            (args.out / f"memory-{start:x}.bin").write_bytes(data)
        text = "groups {} {} {}\nsubgroup 32\n".format(*grid)
        text += "".join(f"spec {i} {v}\n" for i, v in sorted(specs.items()))
        for head in heads.values():
            addr = head["bda"]
            text += f"watch {addr:x} {addr + 12:x}\n"
        (args.out / "dispatch.txt").write_text(text)
        report = {"source": SOURCE, "artifact": fields["artifact"][0],
                  "producer": int(fields["producer"][0]), "grid": grid,
                  "native_heads": heads, "native_output_ranges": outputs,
                  "native_membership_capture": str(args.capture.resolve())}
        (args.out / "native-result.json").write_text(json.dumps(report, indent=2) + "\n")
    except (OSError, KeyError, ValueError, struct.error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
