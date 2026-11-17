#!/usr/bin/env python3
"""Inspect one authenticated Run43 vertex product. No compilation or GPU work."""
from pathlib import Path
import argparse
import hashlib
import json
import re
import struct
import subprocess

SOURCE = "edb66d265d8a1b2aef499aac3e542608ffea10b93b63be08f1da6d7de3ee2786"
ORIGINAL = "b57b9ecd75d7bcd8a4763089ae3916704d0b9f5cc3ccea1219e83662b65bf095"
BUILD = "39090080b86fa59951a4216eb47e2e6333974523"
BASE = "caf14cb00d031f2bdf519c1ea5d08bed3e9fbb72"
FIX = "00d04c0b6bda5d5128316bde45cf6c2cbc3e983a"
ROOT = Path("/home/igorw/Documents/zelda-worktrees")
WORK = ROOT / "forest-native-vertex-position-20261117"
CAPTURE = ROOT / "forest-runtime-image-integration-20261116/build/forest-build-42/late-fog-d3-operation/capture/fog"
STORE = Path("/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source")
REFS = Path("/home/igorw/Server/Frameworks/zelda-references")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(path, expected=None):
    path = Path(path)
    size = path.stat().st_size
    assert size <= 8 * 1024 * 1024, (path, size)
    data = path.read_bytes()
    identity = {"path": str(path), "bytes": len(data), "sha256": digest(data)}
    if expected:
        assert identity["sha256"] == expected, identity
    return data, identity


def show(repo, revision, path):
    return subprocess.check_output(["git", "show", f"{revision}:{path}"], cwd=repo)


def anchor(repo, revision, path, start, end):
    data = show(repo, revision, path)
    lines = data.decode().splitlines()
    assert 0 < start <= end <= len(lines)
    return {
        "repository": str(repo), "revision": revision, "path": path,
        "sha256": digest(data), "lines": [start, end],
        "excerpt": "\n".join(f"{i}: {lines[i-1]}" for i in range(start, end + 1)),
    }


def spirv_position(data):
    words = struct.unpack("<%dI" % (len(data) // 4), data)
    assert words[0] == 0x07230203
    instructions, at = [], 5
    while at < len(words):
        size, opcode = words[at] >> 16, words[at] & 0xffff
        assert size and at + size <= len(words)
        instructions.append((at, opcode, words[at + 1:at + size]))
        at += size
    constants = {a[1]: a[2] for _, op, a in instructions if op == 43 and len(a) == 3}
    pointers = {a[0]: (a[1], a[2]) for _, op, a in instructions if op == 32}
    members = [(a[0], a[1]) for _, op, a in instructions
               if op == 72 and len(a) == 4 and a[2:] == (11, 0)]
    assert len(members) == 1
    struct_id, member = members[0]
    variables = [(a[1], a[3:]) for _, op, a in instructions
                 if op == 59 and a[2] == 3 and pointers.get(a[0]) == (3, struct_id)]
    assert len(variables) == 1
    variable, initializer = variables[0]
    assert not initializer
    paths = {variable: ()}
    accesses = []
    for offset, op, a in instructions:
        if op in (65, 66) and a[2] in paths:
            indexes = tuple(constants[i] for i in a[3:])
            paths[a[1]] = paths[a[2]] + indexes
            accesses.append({"word": offset, "result_id": a[1], "indexes": paths[a[1]]})
        if op == 83 and a[0] in pointers and a[2] in paths:
            paths[a[1]] = paths[a[2]]
    stores = [{"word": offset, "pointer_id": a[0], "indexes": paths[a[0]], "value_id": a[1]}
              for offset, op, a in instructions if op == 62 and a[0] in paths]
    assert [row["indexes"] for row in stores] == [(member, 0), (member, 1)]
    assert not any(op == 63 and (a[0] in paths or a[1] in paths) for _, op, a in instructions)
    assert not any(op == 57 and any(v in paths for v in a[3:]) for _, op, a in instructions)
    entry_models = [a[0] for _, op, a in instructions if op == 15]
    assert entry_models == [0]
    bindings = [list(a) for _, op, a in instructions if op == 71 and a[1] == 33]
    assert not bindings
    return {
        "words": len(words), "entry_execution_models": entry_models,
        "position_struct": struct_id, "position_member": member,
        "output_variable": variable, "variable_initializer": None,
        "position_accesses": accesses, "position_stores": stores,
        "stored_components": [0, 1], "missing_components": [2, 3],
        "binding_decorations": bindings,
        "heap_binding_rewrite_changes_words": False,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    assert not args.output.exists(), "use a fresh metadata output"
    operation, op_id = read(str(CAPTURE) + ".operation.json",
        "ce1a8d635c4a2425cf71dc618b00e3f257f14b4a5b96f76a0edfc5909176eb2e")
    assert json.loads(operation)["physical_and_fault_validation"] is True
    producer, prod_id = read(str(CAPTURE) + ".producer.txt",
        "5ac13cde73de627872e1ce6ebc9f585df40dd0fe58ac3ace3bf08a170bd0dfa1")
    text = producer.decode()
    assert "STATUS COMPLETE actual operation output image=843232 generation=530828;" in text
    label = f"pipeline-1398-0-{SOURCE}"
    match = re.search(
        rf"actual_shader label={label} ABI=(\d+) fingerprint=\[([^\]]+)\] "
        r"program=ProgramInfo \{\s+stage: (\w+),", text)
    assert match and match[1] == "1" and match[3] == "Vertex"
    expected_fingerprint = bytes(int(v.strip(), 16) for v in match[2].split(","))
    spv, spv_id = read(str(CAPTURE) + "." + label + ".spv",
        "d3a2d8976351e0bff9007f6c98f814c25d2b3d39a690a6ac3cfd068e152effb9")
    fingerprint = hashlib.sha256(spv + struct.pack("<II", 1, 0)).digest()
    assert fingerprint == expected_fingerprint
    origin, origin_id = read(STORE / "native-direct" / (SOURCE + ".origin"),
        "da95ee4fffc91866f47570047a5ccf731703a74e4fc61f3aea50776978729a4e")
    assert origin[:8] == b"TKNDIR02" and hashlib.sha256(origin[:-32]).digest() == origin[-32:]
    assert origin[8:40].hex() == SOURCE and origin[40:72].hex() == ORIGINAL
    original, original_id = read(STORE / "originals" / (ORIGINAL + ".source"),
        "58d0cb49450fa73586c093b34c38ab507337c91a8765ecb632c448fc674dabb6")
    assert original[:8] == b"TKNOR001" and hashlib.sha256(original[:-32]).digest() == original[-32:]
    control_size, code_size, task_size, task_id = struct.unpack_from("<4Q", original, 40)
    assert (control_size, code_size, task_size, task_id) == (216, 512, 0, 0)
    control = original[72:72 + control_size]
    code = original[72 + control_size:-32]
    declared = struct.unpack_from("<I", control, 0x38)[0]
    assert declared == len(code) == 512
    assert digest(code) == "e5c114d925f2537c26e3d72d081a22c4c408e1cee303abb454081496d78fb74e"
    stores = []
    exits = []
    for site in range(0, declared - 128, 16):
        word = int.from_bytes(code[128 + site:144 + site], "little")
        opcode = word & 0xfff
        if opcode == 0x322:
            address, count = (word >> 40) & 1023, ((word >> 74) & 3) + 1
            assert (word >> 24) & 255 == 255
            assert not (word >> 77) & 1 and not (word >> 79) & 1
            stores.append({"native_site": hex(site), "opcode": hex(opcode),
                           "address": hex(address), "count": count, "src": (word >> 32) & 255})
        if opcode == 0x94d:
            exits.append(hex(site))
    position_stores = [r for r in stores if 0x70 <= int(r["address"], 16) < 0x80]
    assert position_stores == [{"native_site": "0xb0", "opcode": "0x322",
                               "address": "0x70", "count": 2, "src": 0}]
    assert code[53] == 0x30
    references = []
    for name, head, path in [
        ("Hookshot", "6fb89a33fe6f1f576eb9f8072eb031366cbcc4b5",
         "gpu/vk/eden/shader_recompiler/backend/spirv/emit_spirv_special.cpp"),
        ("Longshot", "ac7787515f7c4ca9dc48d70cad74dc009f0172d1",
         "gpu/vk/eden/shader_recompiler/backend/spirv/emit_spirv_special.cpp"),
        ("Lichii", "56deaeec436525ebac13a29848246c3f61b895a8",
         "src/shader_recompiler/backend/spirv/emit_spirv_special.cpp"),
    ]:
        repo = REFS / name
        assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip() == head
        data = show(repo, head, path)
        assert (repo / path).read_bytes() == data
        lines = data.decode().splitlines()
        line = next(i for i, value in enumerate(lines, 1) if "ctx.OpStore(ctx.output_position, default_vector);" in value)
        references.append(anchor(repo, head, path, line - 4, line))
    references.append(anchor(REFS / "Hookshot", references[0]["revision"],
                             "gpu/vk/vk_shader.cpp", 1649, 1656))
    references.append(anchor(REFS / "Lichii", references[2]["revision"],
        "src/shader_recompiler/backend/glsl/emit_glsl_special.cpp", 15, 21))
    paths = [
        ("ampere-spirv/src/decode/images.rs", 31, 46),
        ("ampere-spirv/src/emit/attributes.rs", 238, 243),
        ("ampere-spirv/src/emit.rs", 132, 148),
        ("nvn/src/native/replay/graphics/native/pipeline.rs", 8, 18),
        ("nvn/src/native/replay/graphics/native/pipeline.rs", 141, 165),
        ("vk/src/gpu/game/graphics/heap.rs", 144, 168),
        ("vk/src/gpu/game/graphics/heap.rs", 171, 244),
        ("vk/src/gpu/game/graphics/pipeline/create.rs", 34, 41),
        ("vk/src/gpu/shader_module.rs", 15, 38),
    ]
    owner_anchors = [anchor(WORK, BUILD, p, start, end) for p, start, end in paths]
    identity = show(WORK, FIX, "shader/native_identity.rs").decode()
    assert 'collect(Path::new("../ampere-spirv/src"), &mut files);' in identity
    exclusions = identity.split("files.retain", 1)[1].split("files.extend", 1)[0]
    assert "ampere-spirv" not in exclusions
    before = show(WORK, BASE, "ampere-spirv/src/emit/state.rs")
    after = show(WORK, FIX, "ampere-spirv/src/emit/state.rs")
    assert before != after and b"if self.native.is_none()\n            && guest.stage" in before
    assert b"if guest.stage == Stage::Vertex\n            && let Some(position)" in after
    result = {
        "schema": 1, "source_commit": FIX, "base_commit": BASE,
        "captured_build_revision": BUILD,
        "captured_compiler": "039024c449d97d3c8ead4df967ed9c1c8e61c60ac6b36ffba2226e5fd729093c",
        "operation": op_id, "producer": prod_id, "source_identity": SOURCE,
        "native_origin": origin_id, "original_identity": ORIGINAL, "original": original_id,
        "original_code": {"offset": 288, "bytes": len(code), "declared_bytes": declared,
                          "sha256": digest(code), "graphics_header_bytes": 128,
                          "omap_system_b_byte_offset": 53, "omap_system_b": 48,
                          "position_mask_xyzw": [True, True, False, False],
                          "attribute_stores": stores, "position_stores": position_stores,
                          "exit_sites": exits},
        "artifact": {**spv_id, "abi": 1, "actual_stage": match[3],
                     "filename_nvn_index": 0, "fingerprint_native_index": 0,
                     "content_fingerprint": fingerprint.hex(), **spirv_position(spv)},
        "reference_initializers": references, "frozen_downstream_source": owner_anchors,
        "correction": {"path": "ampere-spirv/src/emit/state.rs",
                       "old_sha256": digest(before), "new_sha256": digest(after),
                       "new_lines": len(after.splitlines()),
                       "initial_position": [0, 0, 0, 1],
                       "entry_only": True, "later_guest_stores_unchanged": True},
        "compiler_identity": {
            "owner": anchor(WORK, FIX, "shader/native_identity.rs", 19, 66),
            "changed_emitter_included": True, "new_identity_rule": False,
            "new_compiler_id": None, "new_artifact_validation": "awaiting root build"},
        "primary_header_reference": {
            "url": "https://download.nvidia.com/open-gpu-doc/Shader-Program-Header/1/Shader-Program-Header.html",
            "supports": "SPH layout and explicit OMAP component flags",
            "does_not_establish": "missing-component default value"},
        "limits": [
            "The three reference implementations share translator ancestry and are not three hardware measurements.",
            "The (0,0,0,1) default is reference-backed compatibility, not proved by SPH or direct console measurement.",
            "The captured driver input module has undefined Z/W. Proprietary machine code and actual hardware exports were not captured.",
            "No claim that missing Z/W caused the white forest or that this patch fixes it.",
            "No build, compiler, test, game or capture was run for this patch by the owner.",
            "This inspector only reads the closed real capture and source revisions. It invokes git show, not a compiler.",
        ],
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"output": str(args.output), "bytes": args.output.stat().st_size,
                      "sha256": digest(args.output.read_bytes()),
                      "stored_components": result["artifact"]["stored_components"],
                      "missing_components": result["artifact"]["missing_components"]}))


if __name__ == "__main__":
    main()
