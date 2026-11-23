#!/usr/bin/env python3
"""Qualify and replay the exact selected packed instruction from a combined Zelda capture."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import time


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def read(path):
    return json.loads(path.read_text())


def receipt(args):
    product = read(args.product)
    native = read(args.run / 'run.json')['native_code']
    selector = product.get('native_capture')
    if (
        not selector or product['manifest'] != digest(args.manifest)
        or native['product']['build_id'] != product['linked']['build_id']
        or native['sha256'] != product['linked']['sha256']
        or product['compiler']['sha256'] != digest(args.candidate)
    ):
        raise ValueError('capture, original manifest and exact capturing compiler must agree')
    data = args.sample.read_bytes()
    magic, entry, pc, word, *_lanes, timestamp = struct.unpack('<8s10Q', data)
    if magic != b'ZSRSRA\0\x01' or [entry, pc, word] != [int(x, 16) for x in selector[1:]]:
        raise ValueError('raw receipt does not match the original capture selector')
    # The runner chooses the private path and hashes the exclusive 88-byte
    # write after its child exits. Sparse checkpoints are not process bounds.
    observed = read(args.run / 'native-slice-run.private.json')
    begin = observed['launch_monotonic_ns']
    end = observed['end_monotonic_ns']
    anchor = observed['input_a3_release_monotonic_ns']
    if (
        observed['selector'] != selector or observed['build_id'] != product['linked']['build_id']
        or observed['sha256'] != product['linked']['sha256']
        or observed['record_sha256'] != hashlib.sha256(data).hexdigest()
        or not begin <= timestamp <= end or (anchor is not None and not begin <= anchor <= end)
    ):
        raise ValueError('slice receipt does not belong to the observed diagnostic game run')
    if anchor is not None:
        edges = [json.loads(line) for line in (args.run / 'input.log').read_text().splitlines()
                 if line.startswith('{')]
        releases = [e['monotonic_ns'] for e in edges if e['press'] == 3 and e['buttons'] == '']
        if releases != [anchor]:
            raise ValueError('runner anchor does not match the original third A release')
    return selector, timestamp, anchor, [begin, end]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'manifest', 'exefs', 'product', 'run', 'sample', 'out'):
        parser.add_argument('--' + name, type=lambda s: Path(s).resolve(), required=True)
    parser.add_argument('--cpu', type=int, required=True, help='one allowed uncontended host CPU')
    parser.add_argument('--rustc', default='rustc')
    parser.add_argument('--clang', default='clang')
    args = parser.parse_args()
    os.umask(0o077)
    selector, taken_ns, input_a3_ns, window_ns = receipt(args)
    module, *site = selector
    os.sched_setaffinity(0, {args.cpu})
    args.out.mkdir(mode=0o700)
    compiled = {}
    for name in ('baseline', 'candidate'):
        compiler = getattr(args, name)
        directory = args.out / name
        start = time.monotonic_ns()
        subprocess.run([compiler, 'replay-slice', args.manifest, args.exefs,
                        module, directory, *site], check=True)
        compile_ns = time.monotonic_ns() - start
        shared = directory / 'slice.so'
        subprocess.run([args.clang, '-shared', '-Wl,-z,defs', '-o', shared, directory / 'slice.o'],
                       check=True)
        compiled[name] = dict(compiler_sha256=digest(compiler), leaf_sha256=digest(shared),
                              emit_wall_ns=compile_ns)
    dirs = [args.out / name for name in compiled]
    isa = [(d / 'slice.isa').read_text() for d in dirs]
    if isa[0] != isa[1]:
        raise ValueError('replay target ISA differs')
    tool = args.out / 'replay-native-slice'
    subprocess.run([args.rustc, '--edition=2024', '-O',
                    Path(__file__).with_suffix('.rs'), '-o', tool], check=True)
    source = Path('/proc/cpuinfo').read_text().split('\n\n')
    cpu = next(part for part in source if part.splitlines()
               and part.splitlines()[0].split()[-1] == str(args.cpu))
    provenance = dict(capture_sha256=digest(args.sample), selector=selector,
                      capture_monotonic_ns=taken_ns, game_process_window_ns=window_ns,
                      capture_relative_to_a3_ns=None if input_a3_ns is None else taken_ns-input_a3_ns,
                      cpu=args.cpu, cpu_identity=cpu,
                      isa=isa[0], outputs=compiled)
    (args.out / 'replay.json').write_text(json.dumps(provenance, indent=2) + '\n')
    with (args.out / 'execution.csv').open('x') as stream:
        subprocess.run([tool, args.sample, *(d / 'slice.so' for d in dirs)],
                       stdout=stream, check=True)


if __name__ == '__main__':
    main()
