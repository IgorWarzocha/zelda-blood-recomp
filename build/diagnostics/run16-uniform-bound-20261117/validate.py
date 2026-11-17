#!/usr/bin/env python3
"""Compile one authentic Run16 request in a fresh ordinary cache and validate it.

Only the integrating owner launches this after a frozen build. A passing result
checks the typed product and SPIR-V structure; it does not execute buffer loads.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct
import sys
import time

HELPER = Path(__file__).resolve().parents[1] / "closed-constant-noinc-20261117/compare.py"
HELPER_SHA = "11990f85ccbca8b9d8dbe77d2357a12864de6d9cc3f2276db04052cba03b6954"
assert hashlib.sha256(HELPER.read_bytes()).hexdigest() == HELPER_SHA
sys.dont_write_bytecode = True
module = importlib.util.spec_from_file_location("captured_record_helpers", HELPER)
shared = importlib.util.module_from_spec(module)
module.loader.exec_module(shared)

REQUEST = "37e68271679d73935a053fef35b0c6cc1d05ea325b95c2db988f35e44dec636a"
SOURCE = "0768a44f04180f18907961b7b459822029b16613487cd092b91e7c141d115727"
OLD_COMPILER = "7eb1a50c17dfcf2fd3fb98fa516dce5ef413e7e449db5ada79f709d13c4b5089"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--producer", type=Path, required=True)
    parser.add_argument("--compiler", required=True)
    parser.add_argument("--source-root", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--validator", type=Path, required=True)
    args = parser.parse_args()
    assert shared.HEX.fullmatch(args.compiler) and args.compiler != OLD_COMPILER
    args.producer = args.producer.resolve()
    args.validator = args.validator.resolve()
    args.source_root = args.source_root.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    args.out = args.out.resolve()
    env = os.environ.copy()
    env["ZELDA_NATIVE_COMPILER_BUDGET"] = str(shared.GIB)
    env["ZELDA_NATIVE_SPIRV_OPTIMIZE"] = "1"
    env.pop("ZELDA_NATIVE_PREP_STREAM", None)
    started = time.monotonic()
    deadline = started + 60
    report = dict(
        ok=False, compiler=args.compiler, old_compiler=OLD_COMPILER,
        request=REQUEST, source=SOURCE, fresh_root=True,
        producer_sha256=shared.digest(args.producer.read_bytes()),
        validator_sha256=shared.digest(args.validator.read_bytes()),
        helper_sha256=HELPER_SHA, script_sha256=shared.digest(Path(__file__).read_bytes()),
        total_budget_seconds=60, worker_address_budget=shared.GIB,
        runtime_zero_behavior_executed=False,
    )
    try:
        actual = shared.run([str(args.producer), "--compiler-id"], args.out, env, deadline, "identity")
        assert actual == args.compiler
        cache = args.out / "native-source"
        cache.mkdir()
        path = args.source_root / "native-graphics-requests" / (REQUEST + ".request")
        raw = path.read_bytes()
        assert len(raw) == 656 and shared.digest(raw) == REQUEST and raw[:8] == b"TKNGFX04"
        assert raw[12:44].hex() == SOURCE
        assert raw[44:47] == bytes([0, 1, 1]) and raw[-3:] == bytes([1, 1, 1])
        subgroup = struct.unpack_from("<I", raw, len(raw) - 13)[0]
        assert subgroup == 64
        report["closure"] = shared.source_closure(args.source_root, cache, SOURCE)
        # Preserve the actual ABI/source/specialization bytes. Only the genuine
        # new compiler identity belongs in the ordinary exact-worker envelope.
        record = b"TKNJOB01" + args.compiler.encode() + raw[8:12] + b"\x01" + raw[12:]
        token = shared.digest(record)
        cold = cache / "native-cold-requests"
        cold.mkdir()
        (cold / (token + ".request")).write_bytes(record)
        assert not (cache / "native-artifacts").exists()
        target = [subgroup, raw[46], raw[45], raw[-3], raw[-2]]
        command = [str(args.producer), "--native-preparation-job", str(cache),
                   "exact-record", token, *map(str, target), "-"]
        report.update(cold_token=token, target=target, command=command,
                      source_abi_specialization_sha256=shared.digest(record[72:]))
        reply = shared.run(command, args.out, env, deadline, "compiler").split("\t")
        assert len(reply) == 3 and reply[0] == "artifact"
        assert all(shared.HEX.fullmatch(v) for v in reply[1:])
        spv = args.out / "artifact.spv"
        product = shared.artifact(cache / "native-artifacts" / (reply[2] + ".spv-cache"), reply[2], spv)
        assert product["fingerprint"] == reply[1] and product["abi"] == 1 and product["stage"] == 0
        shared.run([str(args.validator), "--target-env", "vulkan1.4",
                    "--allow-offset-texture-operand", str(spv)], args.out, env, deadline, "validate")
        report.update(ok=True, artifact=product, typed_worker_validated=True, spirv_val=True)
    except Exception as error:
        report["error"] = str(error)
    report["elapsed_ms"] = round((time.monotonic() - started) * 1000, 3)
    (args.out / "result.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
    print(json.dumps(report, sort_keys=True))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
