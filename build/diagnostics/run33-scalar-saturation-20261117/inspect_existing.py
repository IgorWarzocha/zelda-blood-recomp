#!/usr/bin/env python3
"""Authenticate the exact retained fog pair under a new compiler. No compilation."""
import ast
import collections
import copy
import hashlib
import json
import pathlib
import resource
import struct
from compression import zstd

resource.setrlimit(resource.RLIMIT_AS, (1024 ** 3, 1024 ** 3))
resource.setrlimit(resource.RLIMIT_CPU, (20, 20))
ROOT = pathlib.Path("/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source")
ANALYSIS = pathlib.Path("/home/igorw/Documents/zelda-worktrees/forest-late-image-analysis-20261117")
INTEGRATION = pathlib.Path("/home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116")
OLD = "f5845364c17275cb4d379e8459870fed2b6d0168c2c9436450d24357c4550a24"
NEW = "039024c449d97d3c8ead4df967ed9c1c8e61c60ac6b36ffba2226e5fd729093c"
SOURCE = "669782cb7f4cba4830a716104e4b57951f871f78"
RUN = INTEGRATION / "build/diagnostics/20261117T111718.575794Z-performance"
OUT = pathlib.Path(__file__).parent


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def bounded(path, cap):
    with path.open("rb") as stream:
        data = stream.read(cap + 1)
    assert len(data) <= cap, str(path)
    return data


def definitions(path, names, environment):
    raw = bounded(path, 64 * 1024)
    tree = ast.parse(raw.decode())
    nodes = [n for n in tree.body if isinstance(n, (ast.ClassDef, ast.FunctionDef))
             and n.name in names]
    assert {n.name for n in nodes} == set(names)
    # Load definitions only. No top-level inventory, compiler or disassembler calls.
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(path), "exec"), environment)
    return {"path": str(path), "sha256": sha(raw), "definitions": list(names)}


env = {"root": ROOT, "struct": struct, "hashlib": hashlib}
helpers = [
    definitions(pathlib.Path("/home/igorw/Documents/zelda-worktrees/run13-interface-projection-20261117/build/diagnostics/run13-interface-projection-20261117/inspect_projection.py"),
                ("decode", "encode"), env),
    definitions(ANALYSIS / "build/diagnostics/hdr-compose-static-20261117/inspect_existing_artifact.py",
                ("R",), env),
]
R = env["R"]


def canonical(request, expected):
    spec = copy.deepcopy(request["spec"])
    # Current device-qualified route for this previously authenticated pair.
    spec["runtime_sampled_images"] = expected["runtime_sampled_images"]
    for image in spec["images"]:
        assert image["kind"] == 0 and image["shape"] != 4
        image["format"] = 0
        if spec["runtime_sampled_images"] and image["count"] > 1:
            image["count"] = 0xFFFFFFFF
    for sampler in spec["samplers"]:
        assert sampler["binding"] % 256 == 255
        assert len(sampler["address_modes"]) == sampler["count"]
        assert all(mode in (1, 3, 5, 6, 7) for row in sampler["address_modes"] for mode in row)
        if spec["runtime_sampled_images"] and 2 <= sampler["count"] <= 4096:
            sampler["count"] = 2
        sampler["address_modes"] = [[7, 7, 7] for _ in range(sampler["count"])]
    assert len({(io["location"] & 255, io["component"]) for io in spec["inputs"]}) == len(spec["inputs"])
    assert all(io["scalar"] == 0 and not io["flat"] for io in spec["inputs"])
    spec["inputs"] = []
    assert all(value == 0 for value in spec["fragment_outputs"])
    spec["fragment_outputs"] = []
    assert spec == expected
    return spec


def artifact_key(compiler, source, spec):
    return sha(b"TKNSPV01" + compiler.encode() + b"\1" + struct.pack("<I", 1)
               + bytes.fromhex(source) + env["encode"](spec))


def operations(raw):
    words = struct.unpack("<" + "I" * (len(raw) // 4), raw)
    assert words[0] == 0x07230203
    imports, defs, constants, counts = {}, {}, {}, collections.Counter()
    at = 5
    while at < len(words):
        length, opcode = words[at] >> 16, words[at] & 65535
        assert length and at + length <= len(words)
        row = words[at:at + length]
        if opcode == 11:
            imports[row[1]] = b"".join(v.to_bytes(4, "little") for v in row[2:]).split(b"\0")[0]
        if opcode == 43 and length == 4:
            constants[row[2]] = row[3]
        if opcode == 12 and imports.get(row[3]) == b"GLSL.std.450":
            defs[row[2]] = row
            counts[row[4]] += 1
        if opcode in (124, 83):
            defs[row[2]] = row
        at += length

    def literal(value, depth=0):
        if value in constants:
            return constants[value]
        row = defs.get(value)
        if row and depth < 8 and (row[0] & 65535) in (124, 83):
            return literal(row[3], depth + 1)
        return None

    pairs = []
    for result, row in defs.items():
        if (row[0] & 65535) != 12 or row[4] != 79:
            continue
        left, right = row[5:7]
        inner_id = left if literal(right) == 0x3F800000 else right if literal(left) == 0x3F800000 else None
        inner = defs.get(inner_id)
        if inner and (inner[0] & 65535) == 12 and inner[4] == 80:
            if any(literal(v) == 0 for v in inner[5:7]):
                pairs.append({"nmax_result": inner_id, "nmin_result": result})
    return {"glsl_counts": dict(sorted(counts.items())), "fclamp43": counts[43],
            "positive_zero_then_one_pairs": pairs, "pair_count": len(pairs),
            "nclamp81_count": counts[81]}


def artifact(key):
    path = ROOT / "native-artifacts" / (key + ".spv-cache")
    raw = bounded(path, 8 * 1024 * 1024)
    assert raw[:8] == b"TKNSPV01" and raw[8:40].hex() == key
    assert sha(raw[:-32]) == raw[-32:].hex()
    declared = struct.unpack_from("<Q", raw, 40)[0]
    assert declared <= 8 * 1024 * 1024
    payload = zstd.decompress(raw[48:-32])
    assert len(payload) == declared
    reader = R(payload)
    fingerprint, abi, stage, count = reader.bytes(32).hex(), reader.word(), reader.byte(), reader.word()
    assert abi == 1 and stage in (0, 4) and count <= 1024 * 1024
    spirv = reader.bytes(count * 4)
    assert sha(spirv + struct.pack("<II", abi, stage)) == fingerprint
    metadata_start = reader.i
    interface = reader.interface()
    local = [reader.word() for _ in range(3)]
    program = reader.program()
    assert reader.i == len(payload) and program["stage"] == stage and program["local_size"] == local
    return {"key": key, "file_sha256": sha(raw), "bytes": len(raw),
            "mtime_ns": path.stat().st_mtime_ns, "fingerprint": fingerprint,
            "spirv_sha256": sha(spirv), "words": count, "stage": stage, "abi": abi,
            "metadata_sha256": sha(payload[metadata_start:]), "interface": interface,
            "program": program, "operations": operations(spirv)}


reference = ANALYSIS / "build/diagnostics/run25-fog-production-20261117/canonical-specializations.json"
rows = json.loads(bounded(reference, 64 * 1024))
results = []
for row in rows:
    request = env["decode"](row["request"])
    raw_request = bounded(ROOT / "native-graphics-requests" / (row["request"] + ".request"), 1024 * 1024)
    assert raw_request[:8] == b"TKNGFX03"
    assert sha(raw_request) == row["request"] and struct.unpack_from("<I", raw_request, 8)[0] == 1
    assert request["source"] == row["source"]
    spec = canonical(request, row["spec"])
    assert sha(env["encode"](spec)) == row["spec_sha256"]
    old_key, new_key = artifact_key(OLD, row["source"], spec), artifact_key(NEW, row["source"], spec)
    assert old_key == row["artifact_key"] and old_key != new_key
    before, after = artifact(old_key), artifact(new_key)
    assert before["interface"] == after["interface"] and before["program"] == after["program"]
    assert before["metadata_sha256"] == after["metadata_sha256"]
    expected = 21 if after["stage"] == 4 else 0
    assert before["operations"]["fclamp43"] == expected and after["operations"]["fclamp43"] == 0
    if expected:
        assert after["operations"]["pair_count"] == expected
    else:
        assert before["spirv_sha256"] == after["spirv_sha256"]
    results.append({"request": row["request"], "request_bytes": len(raw_request),
                    "source": row["source"], "canonical_spec": spec,
                    "canonical_spec_sha256": row["spec_sha256"], "before": before, "after": after})
result = {
    "schema": 1, "run": str(RUN), "source_revision": SOURCE,
    "old_compiler": OLD, "current_compiler": NEW, "helpers": helpers,
    "canonical_reference_sha256": sha(reference.read_bytes()), "products": results,
    "limits": [
        "Existing ordinary preparation artifacts only. No compiler, disassembler, validator or GPU invocation.",
        "Current compiler identity is authenticated through the independently recomputed canonical key and cache envelope.",
        "CPU product production does not establish native driver installation, GPU execution or visible forest correction.",
        "The unchanged vertex content is expected despite its distinct new compiler key.",
    ],
}
OUT.mkdir(parents=True, exist_ok=True)
path = OUT / "production.json"
path.write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps({"result": str(path), "sha256": sha(path.read_bytes()),
                  "products": [{"request": r["request"], "new_key": r["after"]["key"],
                                "words": r["after"]["words"], "old_FClamp": r["before"]["operations"]["fclamp43"],
                                "new_FClamp": r["after"]["operations"]["fclamp43"],
                                "saturation_pairs": r["after"]["operations"]["pair_count"]} for r in results]}))
