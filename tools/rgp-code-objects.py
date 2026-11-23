#!/usr/bin/env python3
"""Inventory executable shader bytes embedded in real Mesa 26.2.5 RGP files.

Format owners: src/amd/common/ac_rgp.c and ac_rgp_elf_object_pack.c in
https://archive.mesa3d.org/mesa-26.2.5.tar.xz. Only metadata is exported.
The code-object database includes installed pipelines which may not execute
in the captured interval. RGP events/waves remain authoritative for cost.
Exact stage byte hashes can establish unchanged code across captures; a hash
mismatch is inconclusive because compilation and relocations can change bytes.
"""
from __future__ import annotations
import argparse
import csv
import hashlib
import json
import mmap
from pathlib import Path
import struct

MAX_OBJECTS = 16384
MAX_OUTPUT = 16 * 1024 * 1024


def unpack(fmt, data, at=0):
    if at < 0 or at + struct.calcsize(fmt) > len(data):
        raise ValueError(f"Truncated {fmt} at {at}")
    return struct.unpack_from(fmt, data, at)


def part(data, at, size):
    if at < 0 or size < 0 or at + size > len(data):
        raise ValueError("Field exceeds containing record")
    return data[at:at + size]


def msgpack(data):
    """The bounded unsigned/string/array/map subset written by Mesa ac_msgpack."""
    at = 0

    def take(size):
        nonlocal at
        value = part(data, at, size)
        at += size
        return value

    def value(depth=0):
        if depth > 16:
            raise ValueError("MessagePack nesting exceeds Mesa metadata")
        tag = take(1)[0]
        if tag < 0x80:
            return tag
        if 0xcc <= tag <= 0xcf:
            return int.from_bytes(take(1 << (tag - 0xcc)), "big")
        if 0xa0 <= tag <= 0xbf or tag in (0xd9, 0xda, 0xdb):
            size = tag & 31 if tag <= 0xbf else int.from_bytes(take(1 << (tag - 0xd9)), "big")
            if size > 65536:
                raise ValueError("Oversized metadata string")
            return bytes(take(size)).decode("utf-8")
        if 0x90 <= tag <= 0x9f or tag in (0xdc, 0xdd):
            size = tag & 15 if tag <= 0x9f else int.from_bytes(take(2 << (tag - 0xdc)), "big")
            if size > 1024:
                raise ValueError("Oversized metadata array")
            return [value(depth + 1) for _ in range(size)]
        if 0x80 <= tag <= 0x8f or tag in (0xde, 0xdf):
            size = tag & 15 if tag <= 0x8f else int.from_bytes(take(2 << (tag - 0xde)), "big")
            if size > 1024:
                raise ValueError("Oversized metadata map")
            result = {}
            for _ in range(size):
                key = value(depth + 1)
                if key in result:
                    raise ValueError("Duplicate metadata key")
                result[key] = value(depth + 1)
            return result
        raise ValueError(f"Unsupported Mesa MessagePack tag {tag:#x}")

    result = value()
    if len(data) - at > 3:
        raise ValueError("Unexpected metadata trailer")
    return result


def cstring(data, at):
    tail = bytes(part(data, at, len(data) - at))
    end = tail.find(b"\0")
    if end < 0:
        raise ValueError("Unterminated ELF string")
    return tail[:end].decode("utf-8")


def elf_inventory(data):
    header = unpack("<16sHHIQQQIHHHHHH", data)
    ident, kind, machine = header[:3]
    if ident[:9] != b"\x7fELF\x02\x01\x01A\0" or kind != 1 or machine != 224:
        raise ValueError("Expected little-endian AMDGPU PAL ELF64 relocatable object")
    shoff, shsize, count, strings_index = header[6], header[11], header[12], header[13]
    if shsize != 64 or count > 64 or strings_index >= count:
        raise ValueError("Unsupported ELF section table")
    sections = [unpack("<IIQQQQIIQQ", data, shoff + i * shsize) for i in range(count)]
    strings = part(data, sections[strings_index][4], sections[strings_index][5])
    named = {cstring(strings, section[0]): section for section in sections[1:]}
    note = named[".note"]
    raw = part(data, note[4], note[5])
    namesize, descsize, notetype = unpack("<III", raw)
    if notetype != 32 or bytes(part(raw, 12, namesize)) != b"AMDGPU\0":
        raise ValueError("Missing AMDGPU PAL metadata")
    metadata = msgpack(part(raw, 12 + ((namesize + 3) & ~3), descsize))
    if metadata["amdpal.version"] != [2, 1] or len(metadata["amdpal.pipelines"]) != 1:
        raise ValueError("Unsupported AMD PAL pipeline metadata")
    pipeline = metadata["amdpal.pipelines"][0]
    internal = pipeline[".internal_pipeline_hash"]
    if len(internal) != 2:
        raise ValueError("Invalid pipeline hash")
    table = named[".symtab"]
    if table[9] != 24 or table[5] % 24 or table[6] >= len(sections):
        raise ValueError("Unsupported ELF symbol table")
    strings_header = sections[table[6]]
    symbols_strings = part(data, strings_header[4], strings_header[5])
    api = pipeline[".shaders"]
    hardware = pipeline[".hardware_stages"]
    symbols = []
    for at in range(table[4], table[4] + table[5], 24):
        name, info, _, section_index, value, size = unpack("<IBBHQQ", data, at)
        if info & 15 != 2 or size == 0:
            continue
        if section_index >= len(sections):
            raise ValueError("Symbol references absent section")
        section = sections[section_index]
        if value < section[3] or value - section[3] + size > section[5]:
            raise ValueError("Executable symbol exceeds section")
        code = part(data, section[4] + value - section[3], size)
        name = cstring(symbols_strings, name)
        stages = [stage for stage, details in hardware.items() if details[".entry_point"] == name]
        if len(stages) != 1:
            raise ValueError(f"Ambiguous hardware stage for {name}")
        stage = stages[0]
        details = hardware[stage]
        symbols.append({
            "symbol": name, "hardware_stage": stage,
            "api_stages": sorted(k for k, v in api.items() if stage in v[".hardware_mapping"]),
            "bytes": size, "sha256": hashlib.sha256(code).hexdigest(),
            "vgpr_count": details[".vgpr_count"], "sgpr_count": details[".sgpr_count"],
            "wavefront_size": details[".wavefront_size"], "lds_bytes": details[".lds_size"],
            "scratch_bytes": details[".scratch_memory_size"],
        })
    return {"internal_pipeline_hash": [f"0x{x:016x}" for x in internal],
            "symbols": sorted(symbols, key=lambda item: item["symbol"])}


def read_capture(path):
    objects, correlations = [], {}
    database_bytes = 0
    with path.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        magic, major, minor, _, cursor = unpack("<5I", data)
        if (magic, major, minor) != (0x50303042, 1, 6):
            raise ValueError("Expected Mesa SQTT file format 1.6")
        while cursor < len(data):
            ident, vminor, vmajor, size, _ = unpack("<IHHii", data, cursor)
            if size < 16 or cursor + size > len(data):
                raise ValueError("Invalid RGP chunk")
            kind = ident & 255
            if kind in (9, 11):
                offset, flags, field, count = unpack("<4I", data, cursor + 16)
                if (vmajor, vminor) != (0, 0) or offset != cursor or flags or count > MAX_OBJECTS:
                    raise ValueError("Unsupported Mesa code/correlation chunk")
                at = cursor + 32
                end = cursor + size
                if kind == 9:
                    database_bytes += size
                    if field != size:
                        raise ValueError("Code database size mismatch")
                    for _ in range(count):
                        elfsize = unpack("<I", data, at)[0]
                        at += 4
                        if at + elfsize > end:
                            raise ValueError("Code object exceeds database")
                        # Copy one ELF at a time; raw code is never exported.
                        objects.append(elf_inventory(part(data, at, elfsize)))
                        at += elfsize
                else:
                    if field != 88:
                        raise ValueError("Unsupported PSO correlation stride")
                    for _ in range(count):
                        api, lo, hi = unpack("<QQQ", data, at)
                        key = (f"0x{lo:016x}", f"0x{hi:016x}")
                        correlations.setdefault(key, set()).add(f"0x{api:016x}")
                        at += field
                if at != end:
                    raise ValueError("Unparsed code/correlation bytes")
            cursor += size
        capture = {"name": path.name, "bytes": len(data),
                   "sha256": hashlib.sha256(data).hexdigest(),
                   "code_database_bytes": database_bytes, "code_objects": len(objects)}
    for item in objects:
        item["api_pso_hashes"] = sorted(correlations.get(tuple(item["internal_pipeline_hash"]), ()))
        if not item["api_pso_hashes"]:
            raise ValueError("Code object lacks an API PSO correlation")
    return capture, objects


def check_elf(path, objects):
    item = elf_inventory(path.read_bytes())
    comparisons = []
    for symbol in item["symbols"]:
        matches = [candidate for candidate in objects
                   if any(s["sha256"] == symbol["sha256"] and s["bytes"] == symbol["bytes"]
                          and s["symbol"] == symbol["symbol"] for s in candidate["symbols"])]
        comparisons.append({"symbol": symbol["symbol"], "bytes": symbol["bytes"],
                            "sha256": symbol["sha256"],
                            "matching_api_pso_hashes": sorted({p for match in matches
                                                             for p in match["api_pso_hashes"]})})
    return {"name": path.name, "internal_pipeline_hash": item["internal_pipeline_hash"],
            "symbols": comparisons}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("captures", nargs="+", type=Path)
    parser.add_argument("--json", type=Path, required=True)
    parser.add_argument("--tsv", type=Path)
    parser.add_argument("--check-elf", type=Path)
    parser.add_argument("--reference-json", type=Path,
                        help="Prior inventory for exact stage-code matches, not PSO-hash reuse")
    parser.add_argument("--pipeline-map", type=Path,
                        help="Explicitly supply only the map from the same capture process/flags")
    args = parser.parse_args()
    captures, unique = [], {}
    for path in args.captures:
        capture, objects = read_capture(path)
        captures.append(capture)
        for item in objects:
            key = json.dumps(item, sort_keys=True)
            if key not in unique:
                unique[key] = {**item, "capture_records": {}}
            records = unique[key]["capture_records"]
            records[path.name] = records.get(path.name, 0) + 1
    objects = sorted(unique.values(), key=lambda item: item["internal_pipeline_hash"])
    for item in objects:
        item["capture_records"] = [item["capture_records"].get(capture["name"], 0)
                                   for capture in captures]
    owners, map_receipt = {}, None
    if args.pipeline_map:
        with args.pipeline_map.open(newline="") as stream:
            for row in csv.DictReader(stream, delimiter="\t"):
                owners.setdefault(f"0x{int(row['driver_hash'], 16):016x}", []).append(row)
        map_receipt = {"name": args.pipeline_map.name,
                       "sha256": hashlib.sha256(args.pipeline_map.read_bytes()).hexdigest(),
                       "pids": sorted({row["pid"] for rows in owners.values() for row in rows}),
                       "provenance": "Caller must verify same process/flags against its controller"}
        for item in objects:
            item["mapped_owners"] = [row for pso in item["api_pso_hashes"]
                                    for row in owners.get(pso, [])]
    reference_receipt = None
    if args.reference_json:
        raw_reference = args.reference_json.read_bytes()
        if len(raw_reference) > MAX_OUTPUT:
            raise ValueError("Reference metadata exceeds the output bound")
        reference = json.loads(raw_reference)
        index = {}
        for item in reference["pipelines"]:
            for symbol in item["symbols"]:
                key = (symbol["symbol"], symbol["bytes"], symbol["sha256"])
                index.setdefault(key, set()).update(item["api_pso_hashes"])
        for item in objects:
            for symbol in item["symbols"]:
                key = (symbol["symbol"], symbol["bytes"], symbol["sha256"])
                symbol["reference_api_pso_hashes"] = sorted(index.get(key, ()))
        reference_receipt = {
            "name": args.reference_json.name,
            "sha256": hashlib.sha256(raw_reference).hexdigest(),
            "scope": "Exact executable-byte equality only; source owners use the current map",
        }
    result = {"format_owner": "Mesa 26.2.5 ac_rgp.c and ac_rgp_elf_object_pack.c",
              "scope": "Installed code inventory; not an executed-event or cost measurement",
              "captures": captures, "capture_records_order": "captures list",
              "unique_pipeline_objects": len(objects),
              "unique_api_pso_hashes": len({p for item in objects for p in item["api_pso_hashes"]}),
              "pipeline_map": map_receipt, "reference_inventory": reference_receipt,
              "pipelines": objects}
    if args.check_elf:
        result["export_check"] = check_elf(args.check_elf, objects)
    raw = (json.dumps(result, separators=(",", ":"), sort_keys=True) + "\n").encode()
    if len(raw) > MAX_OUTPUT:
        raise ValueError("Metadata exceeds the 16 MiB output bound")
    args.json.parent.mkdir(parents=True, exist_ok=True)
    args.json.write_bytes(raw)
    if args.tsv:
        args.tsv.parent.mkdir(parents=True, exist_ok=True)
        with args.tsv.open("w", newline="") as stream:
            writer = csv.writer(stream, delimiter="\t")
            writer.writerow(["api_pso_hash", "symbol", "api_stages", "bytes", "sha256",
                             "vgpr", "sgpr", "wave", "lds_bytes", "scratch_bytes"])
            for item in objects:
                for pso in item["api_pso_hashes"]:
                    for symbol in item["symbols"]:
                        writer.writerow([pso, symbol["symbol"], ",".join(symbol["api_stages"]),
                                         symbol["bytes"], symbol["sha256"], symbol["vgpr_count"],
                                         symbol["sgpr_count"], symbol["wavefront_size"],
                                         symbol["lds_bytes"], symbol["scratch_bytes"]])
    print(json.dumps({"captures": len(captures), "unique_pipeline_objects": len(objects),
                      "metadata_bytes": len(raw),
                      "export_check": result.get("export_check")}, indent=2))


if __name__ == "__main__":
    main()

