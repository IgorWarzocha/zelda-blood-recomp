#!/usr/bin/env python3
# /// script
# dependencies = ["pyelftools==0.33", "msgpack==1.2.4"]
# ///
"""Inventory executable shader bytes embedded in real Mesa 26.2.5 RGP files.

Run with `uv run tools/rgp-code-objects.py CAPTURE --json INVENTORY.json`.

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
from io import BytesIO
import json
import mmap
from pathlib import Path
import struct

import msgpack
from elftools.elf.constants import SH_FLAGS
from elftools.elf.elffile import ELFFile
from elftools.elf.sections import NoteSection, SymbolTableSection

ELFOSABI_AMDGPU_PAL = 65
NT_AMDGPU_METADATA = 32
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


def pal_map(pairs):
    result = {}
    for key, value in pairs:
        if not isinstance(key, str) or key in result:
            raise ValueError(f"Invalid or duplicate PAL metadata key: {key!r}")
        result[key] = value
    return result


def pal_pipeline(data):
    try:
        metadata = msgpack.unpackb(data, object_pairs_hook=pal_map)
    except msgpack.ExtraData as error:
        # Mesa includes up to three alignment bytes in the note descriptor.
        if len(error.extra) > 3:
            raise ValueError("Unexpected PAL metadata trailer") from error
        metadata = error.unpacked
    version = metadata.get("amdpal.version") if isinstance(metadata, dict) else None
    if version != [2, 1] or any(type(component) is not int for component in version):
        raise ValueError("Expected AMD PAL pipeline metadata 2.1")
    pipelines = metadata.get("amdpal.pipelines")
    if not isinstance(pipelines, list) or len(pipelines) != 1:
        raise ValueError("Expected one pipeline per RGP code object")
    return pipelines[0]


def pal_uint(value):
    if type(value) is not int or not 0 <= value < 1 << 64:
        raise ValueError("Expected unsigned PAL metadata value")
    return value


def section_end(section, data):
    end = section["sh_offset"] + section["sh_size"]
    if end > len(data):
        raise ValueError(f"ELF section {section.name!r} exceeds code object")
    return end


def elf_inventory(data):
    elf = ELFFile(BytesIO(data))
    ident = elf["e_ident"]
    if (elf.elfclass != 64 or not elf.little_endian
            or ident["EI_VERSION"] != "EV_CURRENT" or elf["e_version"] != "EV_CURRENT"
            or ident["EI_OSABI"] != ELFOSABI_AMDGPU_PAL or ident["EI_ABIVERSION"] != 0
            or elf["e_type"] != "ET_REL" or elf["e_machine"] != "EM_AMDGPU"):
        raise ValueError("Expected little-endian AMDGPU PAL ELF64 relocatable object")
    stride = elf["e_shentsize"]
    if (stride != elf.structs.Elf_Shdr.sizeof()
            or elf["e_shoff"] + elf.num_sections() * stride > len(data)):
        raise ValueError("Unsupported ELF section table")
    notes = elf.get_section_by_name(".note")
    if not isinstance(notes, NoteSection):
        raise ValueError("Missing AMDGPU PAL note section")
    end = section_end(notes, data)
    descriptors = []
    for note in notes.iter_notes():
        if note["n_offset"] + note["n_size"] > end:
            raise ValueError("ELF note exceeds its containing section")
        if note["n_type"] == NT_AMDGPU_METADATA and note["n_name"] == "AMDGPU":
            descriptors.append(note["n_descdata"])
    if len(descriptors) != 1:
        raise ValueError("Expected one AMDGPU PAL metadata note")
    pipeline = pal_pipeline(descriptors[0])
    internal = pipeline[".internal_pipeline_hash"]
    if not isinstance(internal, list) or len(internal) != 2:
        raise ValueError("Invalid pipeline hash")
    table = elf.get_section_by_name(".symtab")
    stride = elf.structs.Elf_Sym.sizeof()
    if not isinstance(table, SymbolTableSection) or table["sh_entsize"] != stride:
        raise ValueError("Unsupported ELF symbol table")
    section_end(table, data)
    section_end(table.stringtable, data)
    api = pipeline[".shaders"]
    hardware = pipeline[".hardware_stages"]
    symbols = []
    for symbol in table.iter_symbols():
        size = symbol["st_size"]
        if symbol["st_info"]["type"] != "STT_FUNC" or size == 0:
            continue
        index = symbol["st_shndx"]
        if not isinstance(index, int) or not 0 < index < elf.num_sections():
            raise ValueError("Symbol references absent section")
        section = elf.get_section(index)
        section_end(section, data)
        # In ET_REL the symbol value is an offset from its defining section.
        offset = symbol["st_value"]
        if (section["sh_type"] != "SHT_PROGBITS"
                or not section["sh_flags"] & SH_FLAGS.SHF_EXECINSTR
                or offset + size > section["sh_size"]):
            raise ValueError("Symbol does not identify bytes in an executable section")
        start = section["sh_offset"] + offset
        code = memoryview(data)[start:start + size]
        name = symbol.name
        stages = [stage for stage, details in hardware.items() if details[".entry_point"] == name]
        if len(stages) != 1:
            raise ValueError(f"Ambiguous hardware stage for {name}")
        stage = stages[0]
        details = hardware[stage]
        api_stages = []
        for api_stage, shader in api.items():
            mapping = shader[".hardware_mapping"]
            if not isinstance(mapping, list) or not all(isinstance(item, str) for item in mapping):
                raise ValueError("Invalid PAL hardware stage mapping")
            if stage in mapping:
                api_stages.append(api_stage)
        symbols.append({
            "symbol": name, "hardware_stage": stage,
            "api_stages": sorted(api_stages),
            "bytes": size, "sha256": hashlib.sha256(code).hexdigest(),
            "vgpr_count": pal_uint(details[".vgpr_count"]),
            "sgpr_count": pal_uint(details[".sgpr_count"]),
            "wavefront_size": pal_uint(details[".wavefront_size"]),
            "lds_bytes": pal_uint(details[".lds_size"]),
            "scratch_bytes": pal_uint(details[".scratch_memory_size"]),
        })
    return {"internal_pipeline_hash": [f"0x{pal_uint(x):016x}" for x in internal],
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

