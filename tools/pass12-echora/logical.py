#!/usr/bin/env python3
"""Map one exact Rust PASS12 capture to logical NVN operands and mesh consumers."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import struct
import sys

sys.dont_write_bytecode = True
TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
from shader_scan_formats import origin_link, source_record, validate_native

REPLAY = runpy.run_path(str(TOOLS / "prepare-pass12-replay.py"))
SOURCE = REPLAY["SOURCE"]
MESH = re.compile(
    r"nvn\.argument_probe batch=(\d+) sample=(\d+) .* words=\[(\d+), 1, 1\] "
    r"guest_1d=Some\(\(([a-f0-9]+), ([a-f0-9]+), ([a-f0-9]+)\)\) "
    r"guest_words=Some\(\[(\d+), (\d+)\]\) kind=mesh role=(\S+)"
)
BATCH = re.compile(r"nvn\.argument_probe batch=(\d+)")


def physical_row(parts):
    _, phase, bda, size, guest, offset, allocation, filename = parts
    return (phase, int(bda, 16), int(size), None if guest == "-" else int(guest, 16),
            int(offset, 16), int(allocation, 16), filename)


def logical_closure(capture, record, grid, memory):
    control = record["declared_control"]
    c0_bindings = control[0xb1] + 1
    end, = struct.unpack_from("<H", control, 0xba)
    storage = control[0xb2]
    if (any(control[0xa9:0xb1]) or control[0xb3] or control[0xb6]
            or end != 16 * (c0_bindings + storage)):
        raise ValueError("unsupported logical C0 roots, padding or images")
    rows = [physical_row(line.split("\t"))
            for line in (capture / "receipt.tsv").read_text().splitlines() if line.startswith("row\t")]
    driver, = [bda - 4 for phase, bda, *_ in rows if phase == "driver-grid"]
    table, = [data[driver - start:driver - start + end] for start, data in memory
              if start <= driver and driver + end <= start + len(data)]
    rust_header = struct.unpack_from("<4I", table)
    if rust_header[1:] != grid:
        raise ValueError("logical table is not the recorded indirect dispatch")
    bindings = []
    for at in range(16, end, 16):
        guest, size = struct.unpack_from("<QI", table, at)
        if not guest or not size:
            raise ValueError(f"missing expected bound range at C0+{at:x}")
        matches = [(bda, length, base, offset, allocation, file)
                   for phase, bda, length, base, offset, allocation, file in rows
                   if phase == "before" and base is not None and base <= guest < base + length]
        # This shader's bound slices each fit one exact retained logical row.
        # Do not assume that a clipped row or overlapping aliases join by value.
        match, = matches
        bda, length, base, offset, allocation, file = match
        delta = guest - base
        if length - delta < size:
            raise ValueError(f"clipped logical binding at C0+{at:x}")
        label = f"ubo{at // 16 - 1}" if at < c0_bindings * 16 else f"ssbo{at // 16 - c0_bindings}"
        data = (capture / file).read_bytes()[delta:delta + size]
        bindings.append(dict(slot=label, c0_offset=at, guest=f"{guest:x}", size=size,
                             bda=f"{bda + delta:x}", physical_offset=f"{offset + delta:x}",
                             allocation=f"{allocation:x}", capture_file=file, slice_offset=delta,
                             before_sha256=hashlib.sha256(data).hexdigest()))
    return rust_header, (end, 0, 0, 0), bindings


def consumers(log, producer, heads):
    identities = {(h["bda"], h["physical_offset"], h["allocation"]): slot
                  for slot, h in heads.items() if slot in ("4", "5")}
    found = {}
    with log.open() as stream:
        for line_no, line in enumerate(stream, 1):
            if "nvn.argument_probe" not in line:
                continue
            if (SOURCE in line and "kind=dispatch-indirect" in line
                    and (match := BATCH.search(line)) and int(match[1]) > producer):
                break  # no credit for a later frame using the same allocation
            match = MESH.search(line)
            if not match:
                continue
            batch, sample, count = map(int, match.group(1, 2, 3))
            identity = tuple(int(match[i], 16) for i in (4, 5, 6))
            slot = identities.get(identity)
            if slot is None or batch <= producer:
                continue
            source_args = tuple(map(int, match.group(7, 8)))
            if source_args != heads[slot]["native_words"][:2] or count != source_args[0]:
                raise ValueError(f"mesh argument differs from captured output {slot}")
            if match[9] == "color":
                found.setdefault(slot, dict(batch=batch, sample=sample, line=line_no,
                                            original_args=source_args, vk_groups=[count, 1, 1]))
    if not all(slot in found for slot in ("4", "5")):
        raise ValueError("missing bounded same-occurrence color mesh join")
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("source_root", type=Path)
    parser.add_argument("game_log", type=Path)
    args = parser.parse_args()
    try:
        _, grid, _, memory, heads, _, fields = REPLAY["inputs"](args.capture)
        original, task = origin_link(args.source_root, SOURCE)
        record = source_record(args.source_root, original)
        validate_native(record, SOURCE, task)
        rust, echora, bindings = logical_closure(args.capture, record, grid, memory)
        by_slot = {row["slot"]: row for row in bindings}
        for slot, head in heads.items():
            binding = by_slot[f"ssbo{slot}"]
            if (head["guest"], head["bda"], head["physical_offset"], head["allocation"]) != (
                binding["guest"], int(binding["bda"], 16), int(binding["physical_offset"], 16),
                int(binding["allocation"], 16)
            ):
                raise ValueError(f"storage {slot} result lost its original allocation identity")
        producer = int(fields["producer"][0])
        result = dict(source=SOURCE, artifact=fields["artifact"][0], producer=producer, grid=grid,
                      rust_c0_header=rust, echora_indirect_c0_header_before_addons=echora,
                      bindings=bindings, output_heads=heads,
                      color_mesh=consumers(args.game_log, producer, heads))
        print(json.dumps(result, indent=2))
    except (ValueError, OSError, KeyError, struct.error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
