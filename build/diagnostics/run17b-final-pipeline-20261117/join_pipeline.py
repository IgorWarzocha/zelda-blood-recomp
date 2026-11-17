#!/usr/bin/env python3
"""Authenticate one stopped-run recipe and cached products without a compiler."""
import argparse
from collections import Counter
import copy
import ctypes
import ctypes.util
import hashlib
import json
from pathlib import Path
import struct
import subprocess

RECIPE = 'abbfc25460a24450cea136d6e60cdc7148c56727470dc1be6895ca2746e40dcd'
REVISION = '8afde239355d24d53bc152f6d5229c5cf83e7bb9'
COMPILER = '83efc967a97a79c94878897a27ab3b5841a551d2d6b669d1d854ea87e503630c'
LOW_NS, HIGH_NS = 1794889174564000000, 1794889175572000000


def sha(data):
    return hashlib.sha256(data).hexdigest()


def word(data, offset):
    return struct.unpack_from('<I', data, offset)[0]


def bounded(path, limit):
    assert path.stat().st_size <= limit, path
    return path.read_bytes()


class Reader:
    def __init__(self, data):
        self.data, self.at = data, 0

    def raw(self, size):
        end = self.at + size
        assert end <= len(self.data)
        result, self.at = self.data[self.at:end], end
        return result

    def byte(self):
        return self.raw(1)[0]

    def uint(self):
        return word(self.raw(4), 0)

    def vector(self, take, limit=4096):
        count = self.uint()
        assert count <= limit
        return [take() for _ in range(count)]

    def image(self):
        return [self.uint(), self.uint(), *self.raw(6), self.uint(), self.uint(),
                self.vector(self.uint), list(self.raw(4))]

    def sampler(self):
        return [self.uint(), self.uint(), self.vector(lambda: list(self.raw(3)))]

    def spec(self):
        result = dict(flags=list(self.raw(3)), images=self.vector(self.image),
                      samplers=self.vector(self.sampler),
                      inputs=self.vector(lambda: [self.uint(), *self.raw(4)]),
                      outputs=self.vector(self.byte), subgroup=self.uint())
        result['geometry'] = self.byte() if self.byte() else None
        result['patch'] = self.uint()
        result['tess'] = list(self.raw(4)) if self.byte() else None
        result['tail'] = list(self.raw(3))
        assert self.at == len(self.data)
        return result


def encode(spec):
    uint = lambda value: struct.pack('<I', value)
    vector = lambda values, put: uint(len(values)) + b''.join(put(v) for v in values)
    image = lambda v: (uint(v[0]) + uint(v[1]) + bytes(v[2:8]) + uint(v[8])
                       + uint(v[9]) + vector(v[10], uint) + bytes(v[11]))
    sampler = lambda v: uint(v[0]) + uint(v[1]) + vector(v[2], bytes)
    optional = lambda value, put: b'\0' if value is None else b'\1' + put(value)
    return (bytes(spec['flags']) + vector(spec['images'], image)
            + vector(spec['samplers'], sampler)
            + vector(spec['inputs'], lambda v: uint(v[0]) + bytes(v[1:]))
            + vector(spec['outputs'], lambda v: bytes([v])) + uint(spec['subgroup'])
            + optional(spec['geometry'], lambda v: bytes([v])) + uint(spec['patch'])
            + optional(spec['tess'], bytes) + bytes(spec['tail']))


def canonical(spec, stage):
    """Existing artifact_store rules, asserted to this selected request pair."""
    result = copy.deepcopy(spec)
    assert result['flags'] == [0, 1, 1] and result['tail'] == [1, 1, 1]
    assert result['subgroup'] == (64 if stage == 0 else 32)
    assert all(v == 0 for v in result['outputs'])
    result['outputs'] = []
    assert len({(v[0] & 255, v[1]) for v in result['inputs']}) == len(result['inputs'])
    result['inputs'] = [v for v in result['inputs'] if v[2] != 0 or v[3] != 0]
    for value in result['inputs']:
        value[4] = 0
    assert any(v[2] == 0 and v[3] != 4 and v[1] > 1 for v in result['images'])
    for value in result['images']:
        assert value[2] == 0 and value[3] != 4
        value[8] = 0
        if value[1] > 1:
            value[1] = 0xffffffff
    for value in result['samplers']:
        assert value[0] % 256 == 255 and 2 <= value[1] <= 4096
        assert len(value[2]) == value[1]
        assert all(m in (1, 3, 5, 6, 7) for row in value[2] for m in row)
        value[1], value[2] = 2, [[7, 7, 7], [7, 7, 7]]
    return result


def fixed_state(data):
    reader = Reader(data)
    primitive, mesh, samples, negative, mask, alpha = [reader.uint() for _ in range(6)]
    blend = [[reader.uint(), reader.uint()] for _ in range(8)]
    color, channels, polygon = [reader.uint() for _ in range(3)]
    depth = reader.uint() | reader.uint() << 32
    stencil = [[reader.uint() for _ in range(3)] for _ in range(2)]
    offsets = [reader.uint() for _ in range(3)]
    blend_color = [reader.uint() for _ in range(4)]
    depth_clamp, discard, restart, line_width, patch = [reader.uint() for _ in range(5)]
    formats = reader.vector(reader.uint, 8)
    depth_format, stencil_format = reader.uint(), reader.uint()
    bindings = reader.vector(lambda: [reader.uint() for _ in range(3)], 32)
    attributes = reader.vector(lambda: [reader.uint() for _ in range(4)], 32)
    return dict(primitive=primitive, mesh=bool(mesh), samples=samples, negative=bool(negative),
                depth_test=bool(depth & 1), depth_write=bool(depth & 2),
                depth_compare_guest=(depth >> 2) & 15, depth_format=depth_format,
                stencil_format=stencil_format, color_formats=formats, polygon=polygon,
                bindings=bindings, attributes=attributes, discard=bool(discard),
                state_payload_sha256=sha(data))


def original(root, source):
    link = bounded(root / 'native-direct' / (source + '.origin'), 136)
    assert len(link) == 136 and link[:8] == b'TKNDIR02'
    assert link[8:40].hex() == source and sha(link[:-32]) == link[-32:].hex()
    assert link[72:104] == bytes(32)
    original_id = link[40:72].hex()
    raw = bounded(root / 'originals' / (original_id + '.source'), 1024**2)
    assert raw[:8] == b'TKNOR001' and raw[8:40] == link[40:72]
    assert sha(raw[:-32]) == raw[-32:].hex()
    cn, sn, tn, task_id = struct.unpack_from('<QQQQ', raw, 40)
    assert tn == task_id == 0 and len(raw) == 72 + cn + sn + 32
    control, code = raw[72:72 + cn], raw[72 + cn:72 + cn + sn]
    control = control[:word(control, 0x30) or 0xd8]
    code = code[:max(word(control, 0x38), word(control, 0x44))]
    pair = struct.pack('<Q', len(control)) + control + struct.pack('<Q', len(code)) + code
    assert sha(pair + struct.pack('<QQ', 0, 0)) == original_id
    assert sha(b'NATIVE-AMPERE-SOURCE-1' + pair) == source
    stage = ((word(code, 0) >> 10) & 15) - 1
    assert stage in (0, 4)
    instructions = [int.from_bytes(code[i:i + 16], 'little')
                    for i in range(128, word(control, 0x38), 16)]
    operations = Counter(v & 4095 for v in instructions)
    info = dict(original=original_id, original_file_sha256=sha(raw), link_sha256=sha(link),
                source_identity_recomputed=True, original_identity_recomputed=True,
                control_bytes=len(control), control_sha256=sha(control), code_bytes=len(code),
                code_sha256=sha(code), guest_instructions=len(instructions), stage=stage,
                texture_instructions=sum(operations[v] for v in (0xb60, 0xf60)),
                global_loads=sum(operations[v] for v in (0x381, 0x981)),
                global_stores=sum(operations[v] for v in (0x386, 0x986)),
                global_atomics=sum(operations[v] for v in (0x388, 0x984, 0x988)),
                fmul=sum(operations[v] for v in (0x220, 0x820, 0xa20, 0xc20)),
                ffma=sum(operations[v] for v in (0x223, 0x423, 0x623, 0x823, 0xa23, 0xc23, 0xe23)))
    return info, control, code, instructions


def control_shape(control, code, instructions):
    branches, indirects = [], []
    successors = {}
    for index, value in enumerate(instructions):
        op, pred = value & 4095, (value >> 12) & 15
        next_sites = [index + 1]
        if op in (0x944, 0x947) and not (op == 0x947 and (value >> 32) & 3 == 2):
            relative = (value >> 32) & ((1 << 50) - 1)
            if op == 0x947:
                relative &= ~3
            if relative & (1 << 49):
                relative -= 1 << 50
            assert relative % 16 == 0
            target = index + 1 + relative // 16
            assert 0 <= target < len(instructions)
            next_sites = [target] if pred == 7 else [target, index + 1]
            row = dict(pc=index * 16, target=target * 16, predicate=pred, opcode=hex(op))
            if op == 0x944:
                row['noinc_mask_pass'] = ((value & 0xffffffff) & ~0xf000 == 0x944
                                         and (value >> 64) & (0xffffffff ^ 0x3ffff) == 0x03c00000)
                row['possible_caller_link_moves'] = [i * 16 for i, v in enumerate(instructions[:index])
                    if v & 4095 == 0x802 and (v >> 12) & 15 == 7 and (v >> 72) & 15 == 15
                    and (v >> 32) & 0xffffffff == (index + 1) * 16]
            branches.append(row)
        elif op in (0x949, 0x958):
            reg = (value >> 24) & 255
            loads = [dict(pc=i * 16, bank=(v >> 54) & 31, predicate=(v >> 12) & 15,
                          size=(v >> 73) & 7, mode=(v >> 78) & 3)
                     for i, v in enumerate(instructions[:index])
                     if v & 4095 == 0xb82 and (v >> 16) & 255 == reg]
            indirects.append(dict(pc=index * 16, opcode=hex(op), register=reg,
                                  predicate=pred, preceding_matching_loads=loads[-4:]))
            next_sites = []
        elif op == 0x94d and pred == 7 and (value >> 87) & 15 == 7:
            next_sites = []
        elif op == 0x95b and pred == 7:
            next_sites = []
        successors[index] = next_sites
    seen, pending = set(), [0]
    while pending:
        index = pending.pop()
        if index in seen or index == len(instructions):
            continue
        seen.add(index)
        pending.extend(successors[index])
    for row in indirects:
        row['reachable_by_planner_direct_edges'] = row['pc'] // 16 in seen
    lo, hi = word(control, 0x40), word(control, 0x44)
    targets = {0} | {word(code, at) >> 4 for at in range(lo, hi - 3, 4)
                     if word(code, at) >> 4 < len(instructions)}
    return dict(direct_branches=branches, indirects=indirects, constant_bank_bytes=hi - lo,
                constant_target_count=len(targets), constant_targets=sorted(targets))


def artifact(root, key, stage):
    path = root / 'native-artifacts' / (key + '.spv-cache')
    data = bounded(path, 64 * 1024**2)
    assert data[:8] == b'TKNSPV01' and data[8:40].hex() == key
    assert sha(data[:-32]) == data[-32:].hex()
    size = struct.unpack_from('<Q', data, 40)[0]
    assert 41 <= size <= 64 * 1024**2
    lib = ctypes.CDLL(ctypes.util.find_library('zstd'))
    lib.ZSTD_decompress.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
    lib.ZSTD_decompress.restype = ctypes.c_size_t
    output = ctypes.create_string_buffer(size)
    assert lib.ZSTD_decompress(output, size, data[48:-32], len(data) - 80) == size
    payload = output.raw
    abi, kind, count = word(payload, 32), payload[36], word(payload, 37)
    end = 41 + count * 4
    assert kind == stage and end < len(payload)
    assert sha(payload[41:end] + struct.pack('<II', abi, kind)) == payload[:32].hex()
    words = struct.unpack('<' + str(count) + 'I', payload[41:end])
    at, counts, switches = 5, Counter(), []
    while at < count:
        size, opcode = words[at] >> 16, words[at] & 65535
        assert size and at + size <= count
        counts[opcode] += 1
        if opcode == 251:
            switches.append(list(words[at + 3:at + size:2]))
        at += size
    return dict(key=key, fingerprint=payload[:32].hex(), file_sha256=sha(data),
                mtime_ns=path.stat().st_mtime_ns, words=count, abi=abi, stage=kind,
                control_flow=('Structured', 'BlockDispatch', 'InstructionDispatch')[payload[end]],
                phis=counts[245], blocks=counts[248], loops=counts[246],
                switches=sorted(switches, key=lambda values: -len(values))[:2])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    path = args.root / 'native-graphics-pipelines' / (RECIPE + '.pipeline')
    raw = bounded(path, 16384)
    assert raw[:8] == b'NVNGPS01' and sha(raw[40:]) == RECIPE == raw[8:40].hex()
    assert len(raw) == 472 and word(raw, 40) == 2
    assert LOW_NS <= path.stat().st_mtime_ns <= HIGH_NS
    peers = [p.stem for p in path.parent.glob('*.pipeline')
             if LOW_NS <= p.stat().st_mtime_ns <= HIGH_NS]
    assert peers == [RECIPE]
    requests = [raw[44 + i * 32:76 + i * 32].hex() for i in range(2)]
    report = dict(schema=1, runtime_revision=REVISION, compiler=COMPILER,
                  method='Read-only source/record/artifact authentication; no compiler or GPU invocation.',
                  recipe=dict(key=RECIPE, file_sha256=sha(raw), bytes=len(raw), requests=requests,
                              mtime_ns=path.stat().st_mtime_ns, enclosing_hud_ns=[LOW_NS, HIGH_NS],
                              unique_write_in_window=True, fixed_state=fixed_state(raw[108:])), stages=[])
    for request in requests:
        data = bounded(args.root / 'native-graphics-requests' / (request + '.request'), 1024**2)
        assert data[:8] == b'TKNGFX04' and sha(data) == request and word(data, 8) == 1
        source, spec = data[12:44].hex(), Reader(data[44:]).spec()
        assert encode(spec) == data[44:]
        info, control, code, instructions = original(args.root, source)
        normalized = canonical(spec, info['stage'])
        key = sha(b'TKNSPV01' + COMPILER.encode() + b'\1' + data[8:12] + data[12:44] + encode(normalized))
        report['stages'].append(dict(request=request, source=source, source_info=info,
            exact_input_images=spec['images'], actual_sampler_counts=[v[1] for v in spec['samplers']],
            subgroup=spec['subgroup'], artifact=artifact(args.root, key, info['stage']),
            control_shape=control_shape(control, code, instructions)))
    assert sum(row['artifact']['words'] for row in report['stages']) == 90067
    report['lowering_sources'] = {}
    for name in ['shader/src/native/artifact_store.rs', 'ampere-spirv/src/source.rs',
                 'ampere-spirv/src/emit.rs', 'ampere-spirv/src/emit/flow/planner.rs',
                 'ampere-spirv/src/blocks/constant_targets.rs', 'ampere-spirv/src/blocks/returns.rs',
                 'ampere-spirv/src/blocks/returns/caller.rs', 'ampere-spirv/src/emit/dispatch.rs']:
        data = subprocess.check_output(['git', 'show', REVISION + ':' + name], cwd=args.repo)
        report['lowering_sources'][name] = sha(data)
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    print(json.dumps(dict(out=str(args.out), sha256=sha(args.out.read_bytes()),
                         stages=[dict(source=r['source'], artifact=r['artifact']) for r in report['stages']]),
                     sort_keys=True))


if __name__ == '__main__':
    main()
