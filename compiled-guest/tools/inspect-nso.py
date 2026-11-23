#!/usr/bin/env python3
"""Resolve static guest call targets from one prepared NSO, without running it."""
import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "codegen"))
from recomp.nso import Nso, R_AARCH64_RELATIVE


def contains(segment, offset, size=1):
    start, length = segment
    return start <= offset and offset + size <= start + length


def procedure(image, name):
    wanted = name.encode("utf-8") + b"\x00"
    relatives = defaultdict(set)
    for slot, kind, _, addend in image.relocs:
        if kind == R_AARCH64_RELATIVE:
            relatives[slot].add(addend)
    rows = []
    for slot, offsets in relatives.items():
        for offset in sorted(offsets):
            if (any(contains(getattr(image, part), offset, len(wanted))
                    for part in ("text", "rodata", "data"))
                    and image.image.startswith(wanted, offset)):
                rows.append({
                    "name_offset": hex(offset),
                    "slot": hex(slot),
                    "adjacent_text_candidates": [
                        hex(target) for target in sorted(relatives.get(slot + 8, ()))
                        if contains(image.text, target)
                    ],
                })
    return sorted(rows, key=lambda row: int(row["slot"], 16))


def relocation(image, address, symbol):
    rows = []
    for slot, kind, index, addend in image.relocs:
        if address is not None and slot != address:
            continue
        name = None
        defined = None
        if index:
            if index >= len(image.syms):
                raise ValueError(f"relocation at {slot:#x} has invalid symbol index {index}")
            name, _, section, _, _ = image.syms[index]
            defined = bool(section)
        if symbol is None or name == symbol:
            rows.append(dict(slot=hex(slot), type=kind, addend=hex(addend),
                             symbol=name, defined_in_module=defined))
    return rows


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("module", type=Path, help="exact prepared ExeFS NSO file")
    p.add_argument("--expect-sha256", help="require this original module SHA-256")
    query = p.add_mutually_exclusive_group(required=True)
    query.add_argument("--procedure", help="exact name in a relocated name table")
    query.add_argument("--slot", type=lambda v: int(v, 0), help="module-relative GOT or data slot")
    query.add_argument("--symbol", help="exact dynamic relocation symbol")
    query.add_argument("--segment", choices=("text", "rodata", "data"), help="extract a segment")
    p.add_argument("--out", type=Path, help="new private output file for --segment")
    args = p.parse_args()
    if bool(args.segment) != bool(args.out):
        p.error("--segment and --out require each other")
    try:
        with args.module.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if args.expect_sha256 and digest != args.expect_sha256.lower():
            raise ValueError("original module SHA-256 does not match")
        image = Nso(args.module)
        result = dict(module=args.module.name, sha256=digest, build_id=image.build_id)
        if args.segment:
            offset, length = getattr(image, args.segment)
            with os.fdopen(os.open(args.out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as out:
                out.write(memoryview(image.image)[offset:offset + length])
            result.update(segment=args.segment, offset=hex(offset), bytes=length)
        else:
            matches = (procedure(image, args.procedure) if args.procedure is not None
                       else relocation(image, args.slot, args.symbol))
            result.update(matches=matches,
                          evidence="Static NSO relocations; candidates do not establish a runtime call.")
        print(json.dumps(result, indent=2))
        return int("matches" in result and not result["matches"])
    except (OSError, ValueError, AssertionError) as error:
        print(f"inspect-nso: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
