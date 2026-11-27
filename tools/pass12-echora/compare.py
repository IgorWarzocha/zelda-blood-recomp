#!/usr/bin/env python3
"""Compare retired Forest PASS12 arguments and authored candidate multisets."""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import struct
import sys

sys.dont_write_bytecode = True
import logical
from prepare import verify
from shader_scan_formats import bounded, origin_link, source_record, validate_native

BUDGET = 40 << 20
# Verified against the authenticated original, not against observed byte deltas.
# Canopy c7d0/c920 and d7c0..d950; shrub 7f60/8010 and 8f10..90d0;
# auxiliary 58b0/5970 and 5b40..5cd0. The last partial group is not padding work.
APPEND = {4: (0x4b040, 64, 16, 65536), 5: (0x4b040, 64, 16, 4096),
          8: (0x50040, 48, 32, None)}
ROLE = re.compile(r"(pre|post)-(ubo|ssbo)(\d+)-([a-f0-9]+)\Z")


@dataclass(frozen=True)
class Row:
    owner: tuple[str, int, int]
    buffer: tuple[int, int]
    guest: int | None
    data: bytes


def digest(data):
    return hashlib.sha256(data).hexdigest()


def aliases(ranges):
    """Compare relationships, not host-local handles or absolute addresses."""
    owners, joins = defaultdict(list), defaultdict(list)
    for slot, relative, (kind, identity, at), size in ranges:
        owners[kind, identity].append((at, at + size, slot, relative))
    for spans in owners.values():
        active = []
        for at, end, slot, relative in sorted(spans):
            active = [other for other in active if other[1] > at]
            for start, stop, label, offset in active:
                if slot == label:
                    continue
                (a, ao), (b, bo) = sorted(((slot, relative), (label, offset + at - start)))
                joins[a, b, bo - ao].append((ao, ao + min(stop, end) - at))
            active.append((at, end, slot, relative))
    result = []
    for (a, b, delta), spans in sorted(joins.items()):
        merged = []
        for start, end in sorted(spans):
            if merged and start <= merged[-1][1]:
                merged[-1] = merged[-1][0], max(end, merged[-1][1])
            else:
                merged.append((start, end))
        result.extend((a, b, start, start + delta, end - start) for start, end in merged)
    return result


def member(slot, before, after):
    base, stride, group_size, cap = APPEND[slot]
    if len(before) != len(after) or len(after) < 64:
        raise ValueError(f"slot {slot} lacks its original append buffer")
    if struct.unpack_from("<I", before, 0)[0] or struct.unpack_from("<I", before, 12)[0]:
        raise ValueError(f"slot {slot} did not start with empty append counters")
    head = struct.unpack_from("<4I", after)
    if cap is None:
        cap, = struct.unpack_from("<I", before, 48)
        if after[48:52] != before[48:52]:
            raise ValueError("slot 8 changed its own record capacity")
    count = min(head[3], cap)
    if head[0] != (count + group_size - 1) // group_size or base + stride * count > len(after):
        raise ValueError(f"slot {slot} group head and authored record extent disagree")
    records = Counter(after[at:at + stride]
                      for at in range(base, base + stride * count, stride))
    fingerprint = hashlib.sha256()
    for record, duplicates in sorted(records.items()):
        fingerprint.update(record)
        fingerprint.update(struct.pack("<I", duplicates))
    return {"group_count": head[0], "raw_append_count": head[3], "records": count,
            "unique_records": len(records), "multiset_sha256": fingerprint.hexdigest()}, records


def read_native(capture, source_root, log):
    _, grid, _, memory, heads, outputs, fields = logical.REPLAY["inputs"](capture)
    original, task = origin_link(source_root, logical.SOURCE)
    record = source_record(source_root, original)
    validate_native(record, logical.SOURCE, task)
    _, _, bindings = logical.logical_closure(capture, record, grid, memory)
    producer = int(fields["producer"][0])
    mesh = logical.consumers(log, producer, heads)
    before = {binding["slot"]: (capture / binding["capture_file"]).read_bytes()[
        binding["slice_offset"]:binding["slice_offset"] + binding["size"]] for binding in bindings}
    after = {int(slot): b"".join((capture / row[-1]).read_bytes() for row in pieces)
             for slot, pieces in outputs.items()}
    # The receipt exposes the device address and VkBuffer-local offset.
    # Current receipts use one ID per buffer lease. A historical block ID can
    # cover several buffers, so retain the separate BDA-base qualification.
    bases = {row["slot"]: (row["allocation"], int(row["bda"], 16) -
                           int(row["physical_offset"], 16)) for row in bindings}
    relations = aliases((b["slot"], 0, ("native-buffer", bases[b["slot"]],
                                       int(b["physical_offset"], 16)), b["size"]) for b in bindings)
    unknown = [(a, b) for a, (block, base) in bases.items()
               for b, (other, second) in bases.items()
               if a < b and block == other and base != second]
    return grid, mesh, before, after, relations, unknown


def read_device(directory):
    receipt = bounded(directory / "device.tsv", 2 << 20).decode().splitlines()
    version, serial, present, epoch, scope = receipt[0].split("\t")
    if version != "device-v1" or int(serial) <= 0 or scope not in ("descriptor-only", "named-pages-only"):
        raise ValueError("invalid retired Echora receipt")
    if int(bounded(directory / "recorded.txt", 512).decode().split()[2]) != int(serial):
        raise ValueError("selected and retired reference receipts name different submissions")
    rows, size = {}, 0
    for i, line in enumerate(receipt[1:]):
        kind, name, guest, owner_kind, owner_id, owner_at, buffer, at, length, file = line.split("\t")
        length = int(length)
        size += length
        if (kind != "row" or name in rows or file != f"device-{i}.bin"
                or i >= 8192 or not 0 < length <= size <= BUDGET):
            raise ValueError("duplicate, invalid or over-budget device range")
        path = directory / file
        if path.is_symlink() or path.stat().st_size != length:
            raise ValueError("device readback missing or truncated")
        rows[name] = Row((owner_kind, int(owner_id, 16), int(owner_at, 16)),
                         (int(buffer, 16), int(at, 16)), None if guest == "-" else int(guest, 16),
                         bounded(path, length))
    grid = {name: struct.unpack("<3I", rows[f"{name}-grid"].data) for name in ("guest", "driver")}
    if any(not 0 <= value[0] <= 4096 or value[1:] != (1, 1) for value in grid.values()):
        raise ValueError("unexpected reference compaction geometry")
    slots, c0 = {}, None
    for line in bounded(directory / "layout.txt", 128 << 10).decode().splitlines():
        if line.startswith("c0-binding "):
            if c0 is not None:
                raise ValueError("duplicate Echora C0 descriptor")
            binding = int(line.split()[1])
            actual = rows[f"descriptor-{binding}"].data
            recorded = bounded(directory / f"uniform-0-{binding}.bin", 64 << 10)
            if not actual.startswith(recorded):
                raise ValueError("Echora C0 descriptor disagrees with the selected bytes")
            c0 = struct.unpack_from("<4I", actual)
        if line.startswith("storage-slot "):
            _, slot, guest, length = line.split()
            if int(slot) in slots:
                raise ValueError("duplicate storage role")
            slots[int(slot)] = int(guest, 16), int(length, 16)
    by_role = {}
    for name, row in rows.items():
        if name.startswith(("pre-", "post-")):
            phase, kind, slot, at = ROLE.fullmatch(name).groups()
            by_role.setdefault((phase, kind, int(slot)), []).append((int(at, 16), row))
    for parts in by_role.values():
        parts.sort(key=lambda x: x[0])

    def merge(parts, guest):
        if guest is None:
            raise ValueError("named binding has no guest range")
        offset = 0
        for at, row in parts:
            if at != offset or row.guest != guest + offset:
                raise ValueError("hole or unexpected address in named binding")
            offset += len(row.data)
        return b"".join(row.data for _, row in parts)

    before, after, mesh, topology = {}, {}, {}, []
    for (phase, kind, slot), parts in by_role.items():
        if phase == "pre":
            before[f"{kind}{slot}"] = merge(parts, parts[0][1].guest)
            topology.extend((f"{kind}{slot}", at, row.owner, len(row.data)) for at, row in parts)
    for slot in range(4, 9):
        pre, post = (by_role[(phase, "ssbo", slot)] for phase in ("pre", "post"))
        guest, size = slots[slot]
        after[slot] = merge(post, guest)
        if len(after[slot]) != size or len(pre) != len(post) or any(
            (a, x.owner, x.guest, x.buffer, len(x.data)) !=
            (b, y.owner, y.guest, y.buffer, len(y.data)) for (a, x), (b, y) in zip(pre, post)
        ):
            raise ValueError(f"retired output {slot} lost its full producer identity")
        if slot not in (4, 5):
            continue
        line = bounded(directory / f"mesh-{slot}.tsv", 1024).decode().split("\t")
        tag, role, writer, reader, frame, address, kind, owner, offset, count, first, x, y, z, vs, fs = line
        if (tag != "mesh-v1" or int(role) != slot or int(writer) != int(serial) or int(reader) <= int(writer)
                or int(frame) != int(present) or int(address, 16) != guest
                or (kind, int(owner, 16), int(offset, 16)) != post[0][1].owner
                or (int(count), int(first)) != struct.unpack_from("<2I", after[slot])
                or not 0 <= int(x) <= int(count) or (int(y), int(z)) != (1, 1)):
            raise ValueError(f"mesh {slot} did not read the retired output identity")
        mesh[str(slot)] = {"serial": int(reader), "original_args": [int(count), int(first)],
                           "vk_groups": [int(x), int(y), int(z)], "stages": [vs, fs.strip()]}
    return {"serial": int(serial), "present": int(present), "pool_epoch": int(epoch),
            "global_scope": scope, "grid": grid, "c0_header": c0, "mesh": mesh,
            "named_input_aliases": aliases(topology)}, before, after


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("source_root", type=Path)
    parser.add_argument("game_log", type=Path)
    parser.add_argument("reference", type=Path, nargs="?", help="Echora selected directory")
    args = parser.parse_args()
    try:
        grid, mesh, before, after, relations, unknown = read_native(args.capture, args.source_root, args.game_log)
        result = {"native": {"grid": grid, "mesh": mesh, "named_input_aliases": relations,
                             "same_block_cross_buffer_bind_offsets_unknown": unknown},
                  "membership": {}}
        reference = None
        if args.reference:
            verify(args.source_root, args.reference, require_builtin=False)
            reference, ref_before, ref_after = read_device(args.reference)
            result["reference"] = reference
            checks = {}
            for label, native in before.items():
                other = ref_before.get(label)
                checks[label] = ("unobserved" if other is None else
                                 "equal" if other == native else
                                 "equal-selected-prefix" if len(other) < len(native) and native.startswith(other)
                                 else "different")
            result["compared_named_input_bytes"] = checks
            result["named_input_aliases_equal"] = None if unknown else relations == reference["named_input_aliases"]
            result["guest_grid_changed"] = tuple(grid) != reference["grid"]["guest"]
            result["driver_grid_changed"] = tuple(grid) != reference["grid"]["driver"]
            result["reference_grid_limited"] = reference["grid"]["guest"] != reference["grid"]["driver"]
            result["interpretation"] = ("Measured receipt differences only. Named-byte parity does not "
                                        "prove matching poses or reads outside captured ranges.")
        for slot in range(4, 9):
            if slot not in APPEND:
                def side(seed, result):
                    if len(seed) != len(result) or len(result) % 4:
                        raise ValueError("partial non-append output")
                    return {"post_sha256": digest(result), "words_changed": sum(
                        a != b for a, b in zip(struct.iter_unpack("<I", seed),
                                               struct.iter_unpack("<I", result)))}
                seed = f"ssbo{slot}"
                result["membership"][slot] = {"native": side(before[seed], after[slot])}
                if reference:
                    result["membership"][slot]["reference"] = side(ref_before[seed], ref_after[slot])
                continue
            info, records = member(slot, before[f"ssbo{slot}"], after[slot])
            row = {"native": info}
            if reference:
                ref_info, ref_records = member(slot, ref_before[f"ssbo{slot}"], ref_after[slot])
                row.update(reference=ref_info, matched_records=sum((records & ref_records).values()),
                           native_only=sum((records - ref_records).values()),
                           reference_only=sum((ref_records - records).values()))
            result["membership"][slot] = row
        print(json.dumps(result, indent=2))
    except (ValueError, OSError, KeyError, IndexError, AttributeError, struct.error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
