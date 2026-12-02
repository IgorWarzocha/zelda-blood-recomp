"""Inspect original Ampere sample sites and exact FSHA 9 fragment reflection."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import struct

from ._native_sources import original_source, source_link
from ._romfs import RomFS


def u16(data, at):
    return struct.unpack_from("<H", data, at)[0]


def u32(data, at):
    return struct.unpack_from("<I", data, at)[0]


def ptr(data, at):
    return struct.unpack_from("<Q", data, at)[0]


def span(data, at, size):
    if not 0 <= at <= at + size <= len(data):
        raise ValueError(f"invalid span {at:#x}+{size:#x}")
    return data[at:at + size]


def name(data, at):
    size = u16(data, at)
    field = span(data, at + 2, size + 1)
    if not at or field[-1] != 0:
        raise ValueError(f"invalid resource name at {at:#x}")
    return field[:-1].decode()


def dictionary(data, at):
    if not at:
        return []
    if u32(data, at) != 0:
        raise ValueError(f"invalid FSHA resource dictionary at {at:#x}")
    count = u32(data, at + 4)
    span(data, at + 8, 16 * (count + 1))
    names = [name(data, ptr(data, at + 32 + i * 16)) for i in range(count)]
    if len(set(names)) != count:
        raise ValueError("duplicate resource dictionary names")
    return names


def reflect(data, originals):
    # FSHA 9 model/program and BNSH descriptor boundaries follow
    # shader/src/archive/{vertex_profiles/bfsha,bnsh}.rs.
    if (data[:4] != b"FSHA" or u16(data, 10) != 9 or data[12:14] != b"\xff\xfe"
            or u32(data, 0x1c) != len(data)):
        raise ValueError("expected a complete little-endian FSHA 9 archive")
    models = ptr(data, 0x48)
    model_names = dictionary(data, ptr(data, 0x50))
    if len(model_names) != u16(data, 0x78):
        raise ValueError("FSHA model count mismatch")
    span(data, models, len(model_names) * 0x100)
    result = defaultdict(list)
    # Code length is only an index. Both declared original extents must match bytes.
    by_length = defaultdict(list)
    for digest, (ctl, code, task_id) in originals.items():
        if not task_id:
            by_length[len(code)].append((digest, ctl, code))
    for i, model_name in enumerate(model_names):
        at = models + i * 0x100
        if name(data, ptr(data, at)) != model_name:
            raise ValueError("FSHA model ownership mismatch")
        bn = ptr(data, at + 0xa8)
        binary = span(data, bn, u32(data, bn + 0x1c))
        if binary[:8] != b"BNSH\0\0\0\0":
            raise ValueError("FSHA model has no BNSH")
        table, nvariants = ptr(binary, 0x80), u32(binary, 0x7c)
        span(binary, table, nvariants * 64)
        programs, count = ptr(data, at + 0x88), u16(data, at + 0xe8)
        span(data, programs, count * 64)
        kinds = [(kind, field, dictionary(data, ptr(data, at + names)))
                 for kind, field, names in (("samplers", 0, 0x40), ("uniforms", 16, 0x60),
                                             ("storage", 24, 0x78))]
        for index in range(count):
            pr = programs + index * 64
            variation = ptr(data, pr + 0x20) - bn
            if (ptr(data, pr + 0x28) != at or (variation - table) % 64
                    or not table <= variation < table + nvariants * 64):
                raise ValueError("FSHA program / BNSH variation ownership mismatch")
            program = ptr(binary, variation + 0x10)
            fragment = ptr(binary, program + 8 + 4 * 8) if program else 0
            if not fragment:
                continue
            ctl_size = u32(binary, fragment + 28)
            ctl = span(binary, ptr(binary, fragment + 8), ctl_size)
            code = span(binary, ptr(binary, fragment + 16), u32(binary, fragment + 24))
            if ctl[:8] != bytes.fromhex("34127698c9000000"):
                continue
            ctl_len = u32(ctl, 0x30) or 0xd8
            normalized = (span(ctl, 0, ctl_len), span(code, 0, max(u32(ctl, 0x38), u32(ctl, 0x44))))
            for digest, want_ctl, want_code in by_length[len(normalized[1])]:
                if normalized != (want_ctl, want_code):
                    continue
                row = dict(model=model_name, program=index, variation=(variation - table) // 64)
                for kind, field, names in kinds:
                    bindings = []
                    if offset := ptr(data, pr + field):
                        span(data, offset, len(names) * 8)
                        for j, binding in enumerate(names):
                            slot = u32(data, offset + j * 8 + 4)  # fragment half of pair
                            if slot != 0xffffffff:
                                bindings.append(dict(slot=slot, name=binding))
                    row[kind] = sorted(bindings, key=lambda x: (x["slot"], x["name"]))
                result[digest].append(row)
    return result


def sample_sites(code, start, end):
    # These are the sampled-image opcodes in ampere-spirv/src/analysis.rs,
    # not all memory/texture operations. Preserve raw words alongside decoding.
    ops = {0xb60: "TEX", 0xf60: "TEX", 0x361: "TEX", 0xb63: "TLD4", 0xf63: "TLD4",
           0xb69: "TMML", 0xf69: "TMML", 0x36a: "TMML", 0xb66: "TLD", 0xf66: "TLD",
           0x367: "TLD", 0xb6c: "TXD", 0xf6c: "TXD", 0xb6f: "TXQ", 0x370: "TXQ"}
    for pc in range(start, end, 16):
        w = int.from_bytes(span(code, pc, 16), "little")

        def bits(at, size):
            return w >> at & ((1 << size) - 1)

        op = bits(0, 12)
        if op not in ops:
            continue
        dim = bits(61, 3)
        if op >= 0xf00:
            handle = f"UR{bits(40, 6)}"
        elif op == 0x361:
            # Put the bindless handle after the normalized coordinate operands.
            count = [1, 2, 3, 3, 2, 3, 0, 4][dim]
            total = count + 1 + int(bits(87, 3) in (2, 3, 6, 7)) + bits(76, 1) + bits(78, 1)
            a = (total + 1) // 2 if bits(60, 1) and total <= 4 else count
            base, offset = (bits(24, 8), count) if count < a else (bits(32, 8), count - a)
            handle = f"R{min(255, base + offset)}"
        elif op == 0x367:
            count = [1, 2, 3, 0, 0, 3, 0, 0][dim]
            handle = f"R{min(255, bits(32, 8) + count - (count + 2) // 2)}" if count else "unknown"
        elif op in (0x36a, 0x370):
            handle = f"R{bits(32 if op == 0x36a else 24, 8)}"
        else:
            handle = f"C{bits(54, 5)}+0x{bits(40, 14) * 4:x}"
        row = dict(pc=f"0x{pc:x}", raw=f"{w:032x}", op=ops[op], handle=handle,
                   dimension_bits=dim, predicate=bits(12, 4),
                   dref=ops[op] in ("TEX", "TLD4") and bool(bits(78, 1)))
        if ops[op] == "TEX":
            row["lod_mode"] = bits(87, 3)
        yield row


def inspect(original_data):
    ctl, code, task_id = original_data
    if ctl[:8] != bytes.fromhex("34127698c9000000"):
        raise ValueError("not native Ampere control")
    end = u32(ctl, 0x38)
    head = u32(code, 0)
    graphics = head & 31 in (1, 2) and (head >> 5) & 31 == 4
    start = 128 if graphics else 0
    stage = ctl[0x56] if not graphics or ctl[0x56] in (6, 7) else (head >> 10) & 15
    stages = ["unknown", "vertex", "tess_control", "tess_eval", "geometry", "fragment", "task", "mesh"]
    if not start < end <= len(code) or end % 16:
        raise ValueError("invalid original Ampere instruction span")
    fnv = 0xcbf29ce484222325
    for byte in ctl + code:
        fnv = ((fnv ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    out = dict(stage="compute" if not graphics and stage == 5 else stages[stage]
               if stage < len(stages) else "unknown",
               fnv=f"{fnv:016x}", task_id=task_id, instructions=(end - start) // 16,
               sampled_sites=list(sample_sites(code, start, end)))
    if out["stage"] == "fragment":
        out["fragment_mask"] = f"0x{u32(code, 72):08x}"
        out["fragment_depth"] = bool(u32(code, 76) & 2)
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native-source", required=True, type=Path)
    parser.add_argument("--source", action="append", metavar="FULL_COMPILE_SOURCE_KEY")
    parser.add_argument("--original", action="append", metavar="FULL_ORIGINAL_KEY")
    fsha = parser.add_mutually_exclusive_group()
    fsha.add_argument("--bfsha", type=Path, help="decompressed FSHA 9 archive")
    fsha.add_argument("--romfs-index", type=Path, help="indexed RomFS supplying --asset")
    parser.add_argument("--asset", help="exact indexed BFSHA asset path")
    args = parser.parse_args()
    if not (args.source or args.original) or bool(args.asset) != bool(args.romfs_index):
        parser.error("supply --source or --original; --asset and --romfs-index must be paired")
    try:
        sources = defaultdict(list)
        for source in args.source or ():
            sources[source_link(args.native_source, source)[0]].append(source)
        for digest in args.original or ():
            sources.setdefault(digest, [])
        originals = {digest: original_source(args.native_source, digest) for digest in sources}
        matches = None
        if args.bfsha:
            matches = reflect(args.bfsha.read_bytes(), originals)
        elif args.romfs_index:
            with RomFS(args.romfs_index) as romfs:
                matches = reflect(romfs.read(args.asset), originals)
        out = []
        for digest, data in originals.items():
            row = dict(original=digest, sources=sources[digest], **inspect(data))
            if matches is not None:
                row["reflection"] = matches.get(digest, [])
            out.append(row)
        print(json.dumps(out, indent=2))
        return 2 if matches is not None and set(originals) != set(matches) else 0
    except (OSError, KeyError, ValueError, struct.error) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
