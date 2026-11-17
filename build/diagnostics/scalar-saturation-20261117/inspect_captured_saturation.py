#!/usr/bin/env python3
"""Inspect six authenticated captured originals and four existing SPIR-V files."""
import argparse
import collections
import hashlib
import json
import pathlib
import struct

SOURCES = {
    "fog_vertex": "edb66d265d8a1b2aef499aac3e542608ffea10b93b63be08f1da6d7de3ee2786",
    "fog_fragment": "8f339d2ab6c6dd256d60e79757fc214c4348506b42ea941842d4e0d5af952a50",
    "model_vertex": "3cf92f04ce90ac130ea117e2a3f9ece69c990bd0bffa914838caee5c0359dbda",
    "model_fragment": "ddf9554255d2eccdc33a898a916a07605a62061b0bd0002fb668def62c3216dd",
    "effect_vertex": "cc379c26ea29d9f5fec8b094301e1e2f257bbd8c96bf9229dfb43701a36fe9d4",
    "effect_fragment": "89c48251d4fd0c9cbcaaf848f67384090653c9982933bcc7af16efa81d298e15",
}
FAMILIES = {
    "FADD": {0x221, 0x421, 0x621, 0x821, 0xA21, 0xE21},
    "FMUL": {0x220, 0x820, 0xA20, 0xC20},
    "FFMA": {0x223, 0x423, 0x623, 0x823, 0xA23, 0xC23, 0xE23},
    "MUFU": {0x308, 0x908, 0xB08, 0xD08},
    "FMNMX": {0x209, 0x809, 0xA09, 0xC09},
    "FSEL": {0x208, 0x808, 0xA08, 0xC08},
    "FRND": {0x307, 0xB07},
}
ARITHMETIC = {"FADD", "FMUL", "FFMA"}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read(path, cap):
    assert path.stat().st_size <= cap, str(path)
    return path.read_bytes()


def u32(data, at):
    return struct.unpack_from("<I", data, at)[0]


def authenticated(root, identity):
    link_path = root / "native-direct" / (identity + ".origin")
    link = read(link_path, 136)
    assert len(link) == 136 and link[:8] == b"TKNDIR02"
    assert link[8:40].hex() == identity and sha(link[:104]) == link[104:].hex()
    original = link[40:72].hex()
    path = root / "originals" / (original + ".source")
    raw = read(path, 8 * 1024 * 1024)
    assert raw[:8] == b"TKNOR001" and raw[8:40].hex() == original
    assert sha(raw[:-32]) == raw[-32:].hex()
    control_len, code_len, task_len, task_id = struct.unpack_from("<QQQQ", raw, 40)
    assert len(raw) == 72 + control_len + code_len + task_len + 32
    assert task_len == task_id == 0 and link[72:104] == bytes(32)
    control = raw[72:72 + control_len]
    control = control[:u32(control, 0x30) or 0xD8]
    code = raw[72 + control_len:72 + control_len + code_len]
    code = code[:max(u32(control, 0x38), u32(control, 0x44))]
    pair = struct.pack("<Q", len(control)) + control + struct.pack("<Q", len(code)) + code
    assert sha(pair + struct.pack("<QQ", 0, 0)) == original
    assert sha(b"NATIVE-AMPERE-SOURCE-1" + pair) == identity
    end = u32(control, 0x38)
    assert 128 < end <= len(code) and end % 16 == 0
    header = u32(code, 0)
    assert header & 31 in (1, 2) and (header >> 5) & 31 == 4
    metadata = {
        "source": identity, "original": original, "original_path": str(path),
        "original_file_sha256": sha(raw), "direct_link_sha256": sha(link),
        "control_bytes": len(control), "control_sha256": sha(control),
        "code_store_bytes": len(code), "code_store_sha256": sha(code),
        "graphics_header_bytes": 128, "instruction_code_end": end,
        "native_instruction_count": (end - 128) // 16,
        "constants_offset": u32(control, 0x40), "constants_end": u32(control, 0x44),
    }
    return metadata, code[128:end]


def source_modifier_bits(word, which):
    """Mirror only operand locations, not value evaluation or shader compilation."""
    bits = lambda at, count=1: (word >> at) & ((1 << count) - 1)
    form = bits(9, 3)
    if which == 0:
        return bool(bits(73)), bool(bits(72))
    wide = form in ((4, 5, 6) if which == 1 else (2, 3, 7))
    if wide:
        return (False, False) if form in (2, 4) else (bool(bits(62)), bool(bits(63)))
    upper = which == 2 or form in (2, 3, 7)
    return bool(bits(74 if upper else 62)), bool(bits(75 if upper else 63))


def inspect_original(root, name, identity):
    metadata, code = authenticated(root, identity)
    counts, rounding, modifiers, saturation = {}, {}, {}, []
    for at in range(0, len(code), 16):
        word = int.from_bytes(code[at:at + 16], "little")
        opcode = word & 0xFFF
        family = next((k for k, v in FAMILIES.items() if opcode in v), None)
        if family is None:
            continue
        counts[family] = counts.get(family, 0) + 1
        form = (word >> 9) & 7
        operands = [0, 1, 2] if family == "FFMA" else (
            [1] if family in ("MUFU", "FRND") else
            [0, 2 if family == "FADD" and form in (2, 3, 7) else 1])
        for slot in operands:
            absolute, negate = source_modifier_bits(word, slot)
            for label, value in (("abs", absolute), ("neg", negate)):
                key = f"{family}:source{slot}:{label}"
                if value:
                    modifiers[key] = modifiers.get(key, 0) + 1
        if family in ARITHMETIC:
            mode = (word >> 78) & 3
            rounding.setdefault(family, collections.Counter())[str(mode)] += 1
            if (word >> 77) & 1:
                saturation.append({
                    "native_site": hex(at), "opcode": hex(opcode), "family": family,
                    "sat_bit77": 1, "guard": (word >> 12) & 15,
                    "destination_register": (word >> 16) & 255,
                })
    return {"name": name, **metadata, "family_counts": counts,
            "encoded_operand_modifier_counts": modifiers,
            "rounding_bit78_79_counts": rounding,
            "saturation_count": len(saturation), "saturation_sites": saturation}


def inspect_spirv(path):
    raw = read(path, 2 * 1024 * 1024)
    assert len(raw) % 4 == 0
    words = struct.unpack("<" + "I" * (len(raw) // 4), raw)
    assert words[0] == 0x07230203
    imports, ext, opcounts = {}, collections.Counter(), collections.Counter()
    at = 5
    while at < len(words):
        count, opcode = words[at] >> 16, words[at] & 65535
        assert count > 0 and at + count <= len(words)
        inst = words[at:at + count]
        opcounts[opcode] += 1
        if opcode == 11:
            imports[inst[1]] = b"".join(x.to_bytes(4, "little") for x in inst[2:]).split(b"\0")[0]
        if opcode == 12 and imports.get(inst[3]) == b"GLSL.std.450":
            ext[inst[4]] += 1
        at += count
    return {"path": str(path), "bytes": len(raw), "words": len(words),
            "sha256": sha(raw), "fclamp43": ext[43], "nmin79": ext[79],
            "nmax80": ext[80], "fma50": ext[50], "fabs4": ext[4],
            "OpFNegate127": opcounts[127]}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source-store", type=pathlib.Path, required=True)
    parser.add_argument("--integration", type=pathlib.Path, required=True)
    parser.add_argument("--output", type=pathlib.Path, required=True)
    args = parser.parse_args()
    originals = [inspect_original(args.source_store, name, key) for name, key in SOURCES.items()]
    products = []
    for prefix, folder in (("fog", "forest-build-25/late-fog-operation"),
                           ("model", "forest-build-26/model-operation")):
        directory = args.integration / "build" / folder / "capture"
        producer = read(directory / (prefix + ".producer.txt"), 3 * 1024 * 1024)
        operation = read(directory / (prefix + ".operation.json"), 64 * 1024)
        assert json.loads(operation)["physical_and_fault_validation"] is True
        for stage in ("vertex", "fragment"):
            name = prefix + "_" + stage
            identity = SOURCES[name]
            paths = list(directory.glob("*-" + identity + ".spv"))
            assert len(paths) == 1 and identity.encode() in producer
            item = inspect_spirv(paths[0])
            expected = next(r["saturation_count"] for r in originals if r["name"] == name)
            assert item["fclamp43"] == expected
            products.append({"name": name, "source": identity, **item,
                             "operation_metadata_sha256": sha(operation),
                             "producer_metadata_sha256": sha(producer),
                             "FClamp_count_matches_original_SAT": True})
    result = {
        "schema": 1,
        "compiler_source_revision": "f10590d3c7b3e9522d01a905decb4192d0b2d3a4",
        "compiler_identity": "f5845364c17275cb4d379e8459870fed2b6d0168c2c9436450d24357c4550a24",
        "method": "Authenticate existing bytes, honor the compiler code extent, and parse existing SPIR-V only.",
        "limits": [
            "Encoded sites are not per-invocation execution or operand-value evidence.",
            "Source-to-product coverage does not establish the first operation that brightened the scene.",
            "No raw original, image, constant-buffer or SPIR-V payload is copied to this receipt.",
            "No compiler, GPU workload, shader validation tool or synthetic input is invoked.",
        ],
        "originals": originals, "captured_products": products,
    }
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"output": str(args.output), "sha256": sha(args.output.read_bytes()),
                      "saturation_counts": {r["name"]: r["saturation_count"] for r in originals},
                      "captured_FClamp": {r["name"]: r["fclamp43"] for r in products}}))


if __name__ == "__main__":
    main()
