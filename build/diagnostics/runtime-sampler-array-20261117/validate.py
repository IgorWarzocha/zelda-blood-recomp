#!/usr/bin/env python3
"""Validate five authentic sampler requests in independent fresh compiler roots.

The integrating owner supplies the frozen new producer and an uncontended
60-second CPU window. This emits no GPU work. Private inputs and SPIR-V remain
inside --out; result.json contains identities, counts and validation receipts.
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

HELPER = Path(__file__).resolve().parents[1] / 'closed-constant-noinc-20261117/compare.py'
assert hashlib.sha256(HELPER.read_bytes()).hexdigest() == '11990f85ccbca8b9d8dbe77d2357a12864de6d9cc3f2276db04052cba03b6954'
sys.dont_write_bytecode = True
module = importlib.util.spec_from_file_location('captured_record_helpers', HELPER)
shared = importlib.util.module_from_spec(module)
module.loader.exec_module(shared)

CASES = [
    ('native171', '6c519bb51972ba20f7a5589f6c97e2d411bc4994f079e9b00c7d2f6d9be9c56b', 171, 7, 32),
    ('native170', '05016a2baa54400eaebcb2ab463d844c036ac68a02d235206fe29f14f39c7f35', 170, 7, 32),
    ('broad170', '9faf6bb8d2deed96af4b70e616a9d894d598e4d5f9728876aaab665f45edb923', 170, 7, 32),
    ('narrow6', '1f903c5d99b686bdda65db5c0806b7c86a3ec52aef0f1c8c0db13d7220096d0d', 6, 4, 32),
    ('singleton1', '3793e767feaefcd0e89366770c3236c43a146d85219b2b46550c095248771800', 1, 1, 64),
]
PREVIOUS_COMPILER = 'b9a48736df767781e1aae94a44317f3e125b7161dcbc8658d3029ff78432fcb7'


def declarations(path):
    """Inspect actual sampler variable types after ordinary Rust/SPIR-V checks."""
    data = path.read_bytes()
    words = struct.unpack('<' + str(len(data) // 4) + 'I', data)
    assert words[0] == 0x07230203
    samplers, arrays, pointers, constants, bindings, variables = set(), {}, {}, {}, {}, {}
    pos = 5
    while pos < len(words):
        length, opcode = words[pos] >> 16, words[pos] & 65535
        assert length and pos + length <= len(words)
        inst = words[pos:pos + length]
        if opcode == 26:
            samplers.add(inst[1])
        elif opcode == 28:
            arrays[inst[1]] = ('fixed', inst[2], inst[3])
        elif opcode == 29:
            arrays[inst[1]] = ('runtime', inst[2], None)
        elif opcode == 32:
            pointers[inst[1]] = inst[3]
        elif opcode == 43 and length == 4:
            constants[inst[2]] = inst[3]
        elif opcode == 59 and inst[3] == 0:
            variables[inst[2]] = inst[1]
        elif opcode == 71 and inst[2] == 33:
            bindings[inst[1]] = inst[3]
        pos += length
    result = []
    for variable, pointer in variables.items():
        array = arrays.get(pointers.get(pointer))
        if array and array[1] in samplers:
            result.append(dict(binding=bindings[variable], array=array[0],
                               count=None if array[2] is None else constants[array[2]]))
    return sorted(result, key=lambda row: row['binding'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--producer', type=Path, required=True)
    parser.add_argument('--compiler', required=True)
    parser.add_argument('--source-root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--validator', type=Path, required=True)
    args = parser.parse_args()
    assert shared.HEX.fullmatch(args.compiler)
    assert args.compiler not in (shared.OLD_COMPILER, PREVIOUS_COMPILER)
    args.producer = args.producer.resolve()
    args.validator = args.validator.resolve()
    args.source_root = args.source_root.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    args.out = args.out.resolve()
    env = os.environ.copy()
    env['ZELDA_NATIVE_COMPILER_BUDGET'] = str(shared.GIB)
    env['ZELDA_NATIVE_SPIRV_OPTIMIZE'] = '1'
    env.pop('ZELDA_NATIVE_PREP_STREAM', None)
    started = time.monotonic()
    deadline = started + 60
    report = dict(ok=False, compiler=args.compiler, fresh_root_per_case=True,
                  producer_sha256=shared.digest(args.producer.read_bytes()),
                  validator_sha256=shared.digest(args.validator.read_bytes()),
                  helper_sha256=shared.digest(HELPER.read_bytes()),
                  script_sha256=shared.digest(Path(__file__).read_bytes()),
                  total_budget_seconds=60, worker_address_budget=shared.GIB, cases=[])
    try:
        actual = shared.run([str(args.producer), '--compiler-id'], args.out, env, deadline, 'identity')
        assert actual == args.compiler
        for name, request, actual_count, image_groups, subgroup in CASES:
            directory = args.out / name
            cache = directory / 'native-source'
            cache.mkdir(parents=True)
            raw = (args.source_root / 'native-graphics-requests' / (request + '.request')).read_bytes()
            assert shared.digest(raw) == request and raw[:8] == b'TKNGFX04'
            assert raw[44:47] == bytes([0, 1, 1]) and raw[-3:] == bytes([1, 1, 1])
            assert struct.unpack_from('<I', raw, len(raw) - 13)[0] == subgroup
            source = raw[12:44].hex()
            closure = shared.source_closure(args.source_root, cache, source)
            record = b'TKNJOB01' + args.compiler.encode() + raw[8:12] + b'\x01' + raw[12:]
            token = shared.digest(record)
            cold = cache / 'native-cold-requests'
            cold.mkdir()
            (cold / (token + '.request')).write_bytes(record)
            assert not (cache / 'native-artifacts').exists()
            target = [subgroup, raw[46], raw[45], raw[-3], raw[-2]]
            command = [str(args.producer), '--native-preparation-job', str(cache),
                       'exact-record', token, *map(str, target), '-']
            begin = time.monotonic()
            reply = shared.run(command, directory, env, deadline, 'compiler').split('\t')
            elapsed = (time.monotonic() - begin) * 1000
            assert len(reply) == 3 and reply[0] == 'artifact'
            assert all(shared.HEX.fullmatch(v) for v in reply[1:])
            spv = directory / 'artifact.spv'
            product = shared.artifact(cache / 'native-artifacts' / (reply[2] + '.spv-cache'), reply[2], spv)
            assert product['fingerprint'] == reply[1]
            shared.run([str(args.validator), '--target-env', 'vulkan1.4',
                        '--allow-offset-texture-operand', str(spv)], directory, env, deadline, 'validate')
            sampler_types = declarations(spv)
            expected = [dict(binding=255 if name == 'singleton1' else 1279,
                             array='fixed' if name == 'singleton1' else 'runtime',
                             count=1 if name == 'singleton1' else None)]
            assert sampler_types == expected, 'sampler declaration/fallback mismatch'
            report['cases'].append(dict(name=name, request=request, source=source, cold_token=token,
                                        source_abi_specialization_sha256=shared.digest(record[72:]),
                                        actual_sampler_count=actual_count, actual_image_groups=image_groups,
                                        target=target, closure=closure, sampler_declarations=sampler_types,
                                        elapsed_ms=round(elapsed, 3), artifact=product,
                                        typed_worker_validated=True, spirv_val=True))
        a, b, broad, narrow, singleton = report['cases']
        assert a['source'] == b['source'] and broad['source'] == narrow['source']
        same = ['key', 'fingerprint', 'interface_without_control_flow_sha256', 'control_flow']
        assert all(a['artifact'][key] == b['artifact'][key] for key in same)
        assert broad['artifact']['key'] != narrow['artifact']['key']
        report['same_native_interface_shared'] = True
        report['different_image_interface_distinct'] = True
        report['singleton_fixed_count_retained'] = True
        report['ok'] = True
    except Exception as error:
        report['error'] = str(error)
    report['elapsed_ms'] = round((time.monotonic() - started) * 1000, 3)
    (args.out / 'result.json').write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    print(json.dumps(report, sort_keys=True))
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
