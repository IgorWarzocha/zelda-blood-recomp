#!/usr/bin/env python3
"""Retain a bounded completed-startup receipt, separate from later gameplay."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import struct

SOURCE = 'ac71e1fc6cace6237e0db6f7115f85a6138690d5fb465b9453954ee5b662aa3a'
PRIOR = '41f9721cac7f985bcf83661eaa857f1e0acb1c49f21d6af12367d0178d81a297'
ACTUAL = '1f903c5d99b686bdda65db5c0806b7c86a3ec52aef0f1c8c0db13d7220096d0d'
OLD_DRAW = '6908f362026eed77f213bcc75591517ff556d737fd9f2f8d9cfd3e0b262c5c85'
ACTUAL_DRAW = 'd8f93de8272bfae583c11796ffe4e14730aa3cfd64f5b06a12d99d6261ff857f'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def fields(line):
    return {key: int(value) if value.isdigit() else value
            for key, value in re.findall(r'(\w+)=([^\s;,]+)', line)}


def scan(path):
    digest, size, count = hashlib.sha256(), 0, 0
    prefix, records, counts = b'', [], {}
    with path.open('rb') as handle:
        while part := handle.readline(65536):
            digest.update(part)
            size += len(part)
            prefix += part[:max(0, 4096 - len(prefix))]
            if not part.endswith(b'\n'):
                continue
            count += 1
            line = prefix.decode(errors='replace').rstrip()
            prefix = b''
            if 'nvn: image projection inventory ' in line:
                records.append(dict(line=count, kind='cpu_inventory', text=line))
            elif 'nvn: image projection preparation complete ' in line:
                counts['cpu'] = fields(line)
                records.append(dict(line=count, kind='cpu_complete', text=line))
            elif 'nvn: image pipeline projection inventory ' in line:
                records.append(dict(line=count, kind='native_inventory', text=line))
            elif 'nvn: image pipeline projection metadata ' in line:
                records.append(dict(line=count, kind='native_metadata', text=line))
            elif 'nvn: image pipeline projection preparation ' in line:
                counts['native'] = fields(line)
                records.append(dict(line=count, kind='native_complete', text=line))
            elif 'projection' in line and SOURCE in line:
                records.append(dict(line=count, kind='target', text=line))
            if 'nvn: pipeline preparation finished ' in line:
                records.append(dict(line=count, kind='startup_finished', text=line))
                assert 'cpu' in counts and 'native' in counts
                return dict(bytes=size, logical_lines=count, sha256=digest.hexdigest()), counts, records
    raise RuntimeError('Completed preparation marker is not present; no completed-phase receipt')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    helper = Path(__file__).parents[1] / 'run17b-final-pipeline-20261117/join_pipeline.py'
    loader = importlib.util.spec_from_file_location('pipeline_receipt_reader', helper)
    module = importlib.util.module_from_spec(loader)
    loader.loader.exec_module(module)
    run_bytes = (args.run / 'run.json').read_bytes()
    run = json.loads(run_bytes)
    compiler = run['executable']['expected_compiler_id']
    assert compiler == module.COMPILER
    prefix, counts, records = scan(args.run / 'game.err')
    decoded, request_metadata = [], []
    for request in (PRIOR, ACTUAL):
        data = module.bounded(args.root / 'native-graphics-requests' / (request + '.request'), 1024**2)
        assert sha(data) == request and data[:8] in (b'TKNGFX03', b'TKNGFX04')
        assert data[12:44].hex() == SOURCE
        # GraphicsRequest::load migrates schema 3 by appending the absent
        # runtime-array flag; for_device/graphics_image_counts replace it.
        encoded = data[44:] + (b'\0' if data[:8] == b'TKNGFX03' else b'')
        spec = module.Reader(encoded).spec()
        assert module.encode(spec) == encoded
        request_metadata.append(dict(key=request, schema=data[:8].decode(), bytes=len(data),
                                     appended_runtime_flag=data[:8] == b'TKNGFX03'))
        spec['subgroup'] = 32
        spec['flags'] = [0, 1, 1]
        spec['tail'] = [1, 1, 1]
        if request == PRIOR:
            spec['images'] = [spec['images'][index] for index in (0, 3, 5, 6)]
            for index, image in enumerate(spec['images']):
                image[0] = 1024 + index
        canonical = module.encode(module.canonical(spec, 4))
        key = sha(b'TKNSPV01' + compiler.encode() + b'\1' + struct.pack('<I', 1)
                  + bytes.fromhex(SOURCE) + canonical)
        decoded.append((key, canonical))
    assert decoded[0] == decoded[1]
    key = decoded[0][0]
    assert any('canonical=' + key in row['text'] and 'checked=true' in row['text'] for row in records)
    current = module.artifact(args.root, key, 4)
    source_info = module.original(args.root, SOURCE)[0]
    assert any('fingerprint=' + current['fingerprint'] in row['text'] for row in records)
    draws = []
    for identity in (OLD_DRAW, ACTUAL_DRAW):
        data = module.bounded(args.root / 'native-graphics-pipelines' / (identity + '.pipeline'), 16384)
        assert data[:8] == b'NVNGPS01' and data[8:40].hex() == identity == sha(data[40:])
        count = module.word(data, 40)
        assert count == 3
        requests = [data[44 + i * 32:76 + i * 32].hex() for i in range(count)]
        draws.append(dict(key=identity, file_sha256=sha(data), requests=requests,
                          state_sha256=sha(data[44 + 32 * count:])))
    assert draws[0]['requests'][:2] == draws[1]['requests'][:2]
    assert draws[0]['state_sha256'] == draws[1]['state_sha256']
    assert draws[1]['requests'][2] == ACTUAL
    target_native = [row for row in records if 'record=' + OLD_DRAW in row['text']
                     and 'exact key already owner-installed' in row['text']]
    assert len(target_native) == 1
    report = dict(schema=1, run=str(args.run), revision=run['revision'], run_json_sha256=sha(run_bytes),
        host=run['executable'], compiler=compiler, preparation_log_prefix=prefix,
        reader_sha256=sha(helper.read_bytes()), aggregate_counts=counts, receipts=records,
        target=dict(source=SOURCE, source_info=source_info, prior=PRIOR, actual=ACTUAL,
                    requests=request_metadata, retained_groups=[0, 3, 5, 6],
                    canonical_key=key, canonical_spec_sha256=sha(decoded[0][1]),
                    canonical_bytes_equal=True, artifact=current, whole_draws=draws,
                    same_other_stages_and_fixed_state=True, native_check=target_native[0]),
        limits=['This is completed startup evidence from a bounded immutable log prefix.',
                'The historical target was already warm; no new first-visit target install is claimed.',
                'Native candidates after the deadline are explicitly unattempted.',
                'No guest resource readiness, shader execution, presentation or forest acceptance is inferred.'])
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    print(json.dumps(dict(out=str(args.out), sha256=sha(args.out.read_bytes()), counts=counts,
                         prefix=prefix, target_key=key, target_native_line=target_native[0]['line'])))


if __name__ == '__main__':
    main()
