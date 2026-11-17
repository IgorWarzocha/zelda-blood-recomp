#!/usr/bin/env python3
"""Authenticate one retained real source and report selected fixed CBUF MOVs.

No compilation, GPU work, guest-byte output or synthetic input generation.
"""
import argparse
import hashlib
import json
from pathlib import Path
import resource
import signal
import struct


def sha(data):
    return hashlib.sha256(data).hexdigest()


def checked(path, maximum):
    with path.open("rb") as stream:
        data = stream.read(maximum + 1)
    if len(data) > maximum or len(data) < 32:
        raise ValueError(f"invalid retained file length: {path}")
    if hashlib.sha256(data[:-32]).digest() != data[-32:]:
        raise ValueError(f"retained checksum mismatch: {path}")
    return data, data[:-32]


def u32(data, offset):
    return struct.unpack_from("<I", data, offset)[0]


def inspect(args):
    identity = bytes.fromhex(args.source)
    if len(identity) != 32:
        raise ValueError("source identity must be SHA-256")
    link_path = args.root / "native-direct" / f"{args.source}.origin"
    link_file, link = checked(link_path, 136)
    if len(link) != 104 or link[:8] != b"TKNDIR02" or link[8:40] != identity:
        raise ValueError("native source link header mismatch")
    if link[72:] != bytes(32):
        raise ValueError("this bounded inspector requires an unpaired source")
    original = link[40:72]
    source_path = args.root / "originals" / f"{original.hex()}.source"
    source_file, source = checked(source_path, 64 * 1024 * 1024)
    if source[:8] != b"TKNOR001" or source[8:40] != original:
        raise ValueError("original source header mismatch")
    nc, nb, nt, task_id = struct.unpack_from("<4Q", source, 40)
    if nt or task_id or 72 + nc + nb != len(source):
        raise ValueError("original source lengths or task mismatch")
    control = source[72:72 + nc]
    code = source[72 + nc:]
    if (u32(control, 0), u32(control, 4)) != (0x98761234, 0xC9):
        raise ValueError("original control header mismatch")
    declared_control = u32(control, 0x30) or 0xD8
    declared_code = max(u32(control, 0x38), u32(control, 0x44))
    if not (0xB7 <= declared_control <= nc and 16 <= declared_code <= nb):
        raise ValueError("declared source extent mismatch")
    control, code = control[:declared_control], code[:declared_code]
    parts = b"".join(struct.pack("<Q", len(p)) + p for p in (control, code, b""))
    if hashlib.sha256(parts + bytes(8)).digest() != original:
        raise ValueError("original identity mismatch")
    native = b"NATIVE-AMPERE-SOURCE-1" + b"".join(
        struct.pack("<Q", len(p)) + p for p in (control, code)
    )
    if hashlib.sha256(native).digest() != identity:
        raise ValueError("native identity mismatch")
    header = u32(code, 0)
    if header & 31 not in (1, 2) or (header >> 5) & 31 != 4:
        raise ValueError("selected source does not use the graphics layout")
    stage = {1: "Vertex", 2: "TessControl", 3: "TessEval", 4: "Geometry", 5: "Fragment"}
    decoded = []
    for site in args.sites:
        at = 0x80 + site
        if site < 0 or site % 16 or at + 16 > u32(control, 0x38):
            raise ValueError("selected instruction exceeds the declared program")
        word = int.from_bytes(code[at:at + 16], "little")
        bits = lambda start, count: (word >> start) & ((1 << count) - 1)
        bank, byte = bits(54, 5), bits(38, 16)
        if bits(0, 12) != 0xA02 or bits(72, 4) != 15 or bits(91, 1):
            raise ValueError("selected instruction is not the fixed CBUF MOV form")
        if (bank >= 18 and bank != 24) or byte % 4:
            raise ValueError("selected instruction violates CBUF operand decoding")
        decoded.append({
            "site": hex(site), "operation": "MOV", "predicate": bits(12, 4),
            "destination": f"R{bits(16, 8)}", "bank": bank, "byte": hex(byte),
            "width": 4, "address_form": "fixed bank and byte; no register index",
        })
    return {
        "schema": 1, "native_source": identity.hex(), "original_source": original.hex(),
        "checks": ["link checksum", "original checksum", "original identity", "native identity"],
        "link_path": str(link_path), "link_sha256": sha(link_file),
        "source_path": str(source_path), "source_sha256": sha(source_file),
        "control_bytes": len(control), "control_sha256": sha(control),
        "code_bytes": len(code), "code_sha256": sha(code),
        "stage": stage[(header >> 10) & 15], "instruction_header_bytes": 128,
        "selected_instructions": decoded,
        "compiler_invoked": False, "gpu_invoked": False, "guest_bytes_in_output": False,
    }


if __name__ == "__main__":
    resource.setrlimit(resource.RLIMIT_AS, (256 * 1024 * 1024,) * 2)
    signal.alarm(10)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("source")
    parser.add_argument("sites", nargs="+", type=lambda text: int(text, 0))
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    result = inspect(args)
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"result": str(args.output), "checks": result["checks"]}))
