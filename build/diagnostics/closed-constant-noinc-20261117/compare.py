#!/usr/bin/env python3
"""Compare two frozen real fragment artifacts with a new exact typed compiler.

Run only after the integrating owner grants an uncontended compiler window.
Writes private source/SPIR-V files only beneath the explicitly supplied output.
The published result contains identities and structural counts, never guest bytes.
"""
import argparse
from collections import Counter
import ctypes
import ctypes.util
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import signal
import struct
import subprocess
import time

OLD_COMPILER = '3e11663cc18f06fa7eec3abea78d7e0deefa54b30906cf325cfc2f7921d4df93'
CASES = [
    ('run11', '0680f3f2b1bf4a57d4da7b7102d5d779b11656f798c58b68037960542e423fd9',
     '02292d1191b6e7d7c384cfd70d95a51791d5ab0a57d38db0efb1443ae77bab7f',
     '1ae665e1a93a6a504eeebd3e10404e1b5b683bbb0afe7bfa38c31ef48a4461df'),
    ('run12', '05016a2baa54400eaebcb2ab463d844c036ac68a02d235206fe29f14f39c7f35',
     '6955d48a1b792c4085ea7b9d395d4ae79b6d033aeac22fca90e05b7826a0dce8',
     '5f49516a5766d3d9bee62706e651e196c02e11b61014a9717db25173138f2e78'),
]
HEX = re.compile(r'[0-9a-f]{64}')
GIB = 1024**3


def digest(data):
    return hashlib.sha256(data).hexdigest()


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (GIB, GIB))
    resource.setrlimit(resource.RLIMIT_CPU, (30, 30))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def run(command, directory, env, deadline, label):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError('60 second combined comparison budget exhausted')
    with (directory / (label + '.stdout')).open('wb') as out, (directory / (label + '.stderr')).open('wb') as err:
        child = subprocess.Popen(command, cwd=directory, env=env, stdin=subprocess.DEVNULL,
                                 stdout=out, stderr=err, start_new_session=True, preexec_fn=limits)
        try:
            status = child.wait(timeout=min(30, remaining))
        except BaseException:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise
    if status != 0:
        raise RuntimeError(f'{label} exited {status}; retained owned stderr')
    return (directory / (label + '.stdout')).read_text().strip()


def source_closure(root, destination, source):
    link_name = Path('native-direct') / (source + '.origin')
    link = (root / link_name).read_bytes()
    assert len(link) == 136 and link[:8] == b'TKNDIR02'
    assert link[8:40].hex() == source and digest(link[:-32]) == link[-32:].hex()
    assert link[72:104] == bytes(32), 'selected fragments have no paired task'
    original_name = Path('originals') / (link[40:72].hex() + '.source')
    raw = (root / original_name).read_bytes()
    assert raw[:8] == b'TKNOR001' and raw[8:40] == link[40:72]
    assert digest(raw[:-32]) == raw[-32:].hex()
    sizes = struct.unpack_from('<QQQ', raw, 40)
    assert len(raw) == 72 + sum(sizes) + 32
    for name, data in [(link_name, link), (original_name, raw)]:
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    control = raw[72:72 + sizes[0]]
    code = raw[72 + sizes[0]:72 + sizes[0] + sizes[1]]
    (destination.parent / 'control.bin').write_bytes(control)
    (destination.parent / 'code.bin').write_bytes(code)
    start, end = struct.unpack_from('<II', control, 0x40)
    return dict(files={str(link_name): digest(link), str(original_name): digest(raw)},
                C1_offset=start, C1_bytes=end - start, C1_sha256=digest(code[start:end]))


def artifact(path, expected_key, output):
    data = path.read_bytes()
    assert data[:8] == b'TKNSPV01' and data[8:40].hex() == expected_key
    assert digest(data[:-32]) == data[-32:].hex()
    size = struct.unpack_from('<Q', data, 40)[0]
    assert 41 <= size <= 64 * 1024**2
    lib = ctypes.CDLL(ctypes.util.find_library('zstd'))
    lib.ZSTD_decompress.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
    lib.ZSTD_decompress.restype = ctypes.c_size_t
    target = ctypes.create_string_buffer(size)
    assert lib.ZSTD_decompress(target, size, data[48:-32], len(data) - 80) == size
    payload = target.raw
    abi = struct.unpack_from('<I', payload, 32)[0]
    stage = payload[36]
    count = struct.unpack_from('<I', payload, 37)[0]
    end = 41 + count * 4
    assert end < len(payload) and payload[end] < 3
    spv = payload[41:end]
    assert digest(spv + struct.pack('<II', abi, stage)) == payload[:32].hex()
    output.write_bytes(spv)
    words = struct.unpack('<' + str(count) + 'I', spv)
    assert words[0] == 0x07230203
    opcodes, word_totals, phi_widths = Counter(), Counter(), Counter()
    pos = 5
    while pos < count:
        length, opcode = words[pos] >> 16, words[pos] & 65535
        assert length and pos + length <= count
        opcodes[opcode] += 1
        word_totals[opcode] += length
        if opcode == 245:
            phi_widths[(length - 3) // 2] += 1
        pos += length
    return dict(key=expected_key, file_sha256=digest(data), fingerprint=payload[:32].hex(),
                abi=abi, stage=stage, words=count, phis=opcodes[245], phi_words=word_totals[245],
                blocks=opcodes[248], switches=opcodes[251], phi_widths=dict(phi_widths),
                control_flow=('Structured', 'BlockDispatch', 'InstructionDispatch')[payload[end]],
                interface_without_control_flow_sha256=digest(payload[end + 1:]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--producer', type=Path, required=True)
    parser.add_argument('--compiler', required=True)
    parser.add_argument('--source-root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--validator', type=Path, required=True)
    args = parser.parse_args()
    assert HEX.fullmatch(args.compiler) and args.compiler != OLD_COMPILER
    args.producer = args.producer.resolve()
    args.validator = args.validator.resolve()
    args.source_root = args.source_root.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    args.out = args.out.resolve()
    env = os.environ.copy()
    env['ZELDA_NATIVE_COMPILER_BUDGET'] = str(GIB)
    env['ZELDA_NATIVE_SPIRV_OPTIMIZE'] = '1'
    env.pop('ZELDA_NATIVE_PREP_STREAM', None)
    started = time.monotonic()
    deadline = started + 60
    report = dict(ok=False, old_compiler=OLD_COMPILER, new_compiler=args.compiler,
                  producer_sha256=digest(args.producer.read_bytes()),
                  validator_sha256=digest(args.validator.read_bytes()),
                  total_budget_seconds=60, worker_address_budget=GIB, cases=[])
    try:
        actual = run([str(args.producer), '--compiler-id'], args.out, env, deadline, 'identity')
        assert actual == args.compiler
        for name, request, previous_key, previous_sha in CASES:
            directory = args.out / name
            cache = directory / 'native-source'
            cache.mkdir(parents=True)
            raw = (args.source_root / 'native-graphics-requests' / (request + '.request')).read_bytes()
            assert digest(raw) == request and raw[:8] == b'TKNGFX04'
            assert raw[44:47] == bytes([0, 1, 1]) and raw[-13:] == bytes.fromhex('20000000000000000000010101')
            source = raw[12:44].hex()
            closure = source_closure(args.source_root, cache, source)
            # Exact observed specialisation survives byte-for-byte. Only the
            # new producer identity is selected in the ordinary cold envelope.
            record = b'TKNJOB01' + args.compiler.encode() + raw[8:12] + b'\x01' + raw[12:]
            token = digest(record)
            cold = cache / 'native-cold-requests'
            cold.mkdir()
            (cold / (token + '.request')).write_bytes(record)
            before = artifact(args.source_root / 'native-artifacts' / (previous_key + '.spv-cache'), previous_key, directory / 'old.spv')
            assert before['file_sha256'] == previous_sha
            command = [str(args.producer), '--native-preparation-job', str(cache),
                       'exact-record', token, '32', '1', '1', '1', '1', '-']
            begin = time.monotonic()
            reply = run(command, directory, env, deadline, 'compiler').split('\t')
            elapsed = (time.monotonic() - begin) * 1000
            assert len(reply) == 3 and reply[0] == 'artifact' and all(HEX.fullmatch(v) for v in reply[1:])
            after = artifact(cache / 'native-artifacts' / (reply[2] + '.spv-cache'), reply[2], directory / 'new.spv')
            assert after['fingerprint'] == reply[1]
            for label in ('old', 'new'):
                run([str(args.validator), '--target-env', 'vulkan1.4', '--allow-offset-texture-operand',
                     str(directory / (label + '.spv'))], directory, env, deadline, 'validate-' + label)
            interface_equal = before['interface_without_control_flow_sha256'] == after['interface_without_control_flow_sha256']
            row = dict(name=name, request=request, source=source, cold_token=token,
                       source_abi_specialization_sha256=digest(record[72:]), target=[32, 1, 1, 1, 1],
                       closure=closure, elapsed_ms=round(elapsed, 3), before=before, after=after,
                       typed_worker_validated=True, spirv_val_both=True, interface_equal_except_control_flow=interface_equal)
            report['cases'].append(row)
            assert before['abi'] == after['abi'] and before['stage'] == after['stage']
            assert interface_equal, 'complete interface/program changed beyond control-flow classification'
        report['ok'] = True
    except Exception as error:
        report['error'] = str(error)
    report['elapsed_ms'] = round((time.monotonic() - started) * 1000, 3)
    (args.out / 'result.json').write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    print(json.dumps(report, sort_keys=True))
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
