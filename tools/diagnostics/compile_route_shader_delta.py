#!/usr/bin/env python3
"""Compile a checked route's selected shader plan into a private cache layer.

Run via Herdr with a matching prepare-shaders executable. Input evidence is
selection.tsv, plan.jsonl and request-plan.tsv from the observed route. No
device, game or driver pipeline preparation starts here.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run_resources
from server_preparation_transport import HEX, parse_request, relative_path


MOUNT = '''
mount --make-rprivate /
mount -t tmpfs -o size=256M,nr_inodes=16384,mode=0700 tmpfs "$1"
mkdir "$1/upper" "$1/work" "$1/native-source"
mount -t overlay -o "lowerdir=$2,upperdir=$1/upper,workdir=$1/work,userxattr" overlay "$1/native-source"
shift 2
exec "$@"
'''


def records(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def compile_delta(out, producer, temporary):
    request, lower = parse_request(out / 'request-plan.tsv', None)
    source = temporary / 'native-source'
    request_file = out / 'request-overlay.tsv'
    request_file.write_text(''.join(f'{key}\t{value}\n' for key, value in
                                    (request | {'source_root': str(source)}).items()))
    declarations = (out / 'selection.tsv').read_text().splitlines()
    plan = records(out / 'plan.jsonl')
    observed = json.loads((out / 'observed-requests.json').read_text())['requests']
    if not 0 < len(declarations) == len(plan) == len(observed) <= 4096:
        raise ValueError('route selection and planned requests differ')
    jobs, products, owners = [], [], set()
    for index, (decl, row, receipt) in enumerate(zip(declarations, plan, observed)):
        key = row.get('canonical', '')
        if (decl != f"{receipt['kind']}\t{receipt['record']}" or row['index'] != index
                or row.get('source') != receipt['source'] or not HEX.fullmatch(key)):
            raise ValueError(f'plan does not name observed declaration {index}')
        if row['state'] == 'alias' and key in owners:
            continue
        if key in owners or row['state'] not in ('warm', 'cold'):
            raise ValueError(f'unusable route declaration {index}: {row}')
        owners.add(key)
        if row['state'] == 'cold':
            jobs.append((key, decl))
        else:
            products.extend(row['files'])

    with (out / 'compile.err').open('x') as errors:
        for offset in range(0, len(jobs), 512):
            batch = jobs[offset:offset + 512]
            todo = out / f'batch-{offset}.tsv'
            todo.write_text(''.join(f'{key}\t{decl}\n' for key, decl in batch))
            receipt = out / f'batch-{offset}.jsonl'
            with receipt.open('x') as report:
                subprocess.run([producer, '--compile-selected', request_file, todo],
                               stdout=report, stderr=errors, check=True,
                               env=os.environ | {'ZELDA_NATIVE_PRODUCTS_READ_ONLY': '1'})
            rows = records(receipt)
            if sorted(row['canonical'] for row in rows) != sorted(key for key, _ in batch):
                raise ValueError(f'incomplete compiler receipt: {receipt}')
            if failures := [row for row in rows if row['state'] != 'ready']:
                raise ValueError(f'{len(failures)} unresolved products in {receipt}: {failures[0]}')
            products.extend(file for row in rows for file in row['files'])

    target = out / '.cache-partial/native-source'
    target.mkdir(parents=True)
    files = {}
    for record in products:
        relative = relative_path(record['path'])
        digest = record['sha256']
        if not HEX.fullmatch(digest) or files.setdefault(relative, digest) != digest:
            raise ValueError(f'conflicting product receipt: {relative}')
    delta = []
    for relative, digest in files.items():
        if not (temporary / 'upper' / relative).is_file():
            continue  # Already visible in the leased canonical lower.
        destination = target / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(temporary / 'upper' / relative, destination, follow_symlinks=False)
        if destination.is_symlink() or sha256(destination) != digest:
            raise ValueError(f'published bytes do not match the producer receipt: {relative}')
        delta.append(dict(path=str(relative), sha256=digest, size=destination.stat().st_size))
    target.parent.rename(out / 'cache')
    (out / 'result.json').write_text(json.dumps(dict(
        compiler=request['compiler'], canonical_lower=str(lower.parent),
        stage_declarations=len(plan), canonical_stages=len(owners), compiled=len(jobs),
        driver_pipelines_qualified=False, producer_sha256=sha256(producer),
        cache=str(out / 'cache'), delta=delta), indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('producer', type=Path)
    parser.add_argument('--mounted', type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    out, producer = args.directory.resolve(strict=True), args.producer.resolve(strict=True)
    if args.mounted is not None:
        compile_delta(out, producer, args.mounted)
        return 0
    status = run_resources.enter(75, entrypoint=__file__)
    if status is not None:
        return status
    facts, lower = parse_request(out / 'request-plan.tsv', None)
    actual = subprocess.check_output([producer, '--compiler-id'], text=True).strip()
    if actual != facts['compiler']:
        raise ValueError('selected producer does not match the requested compiler')
    if any((out / name).exists() for name in ('cache', '.cache-partial', 'result.json')):
        raise ValueError('select a fresh route delta directory')
    if any(char in str(p) for p in (lower, out) for char in (',', ':', '\\', '\n')):
        raise ValueError('shader-cache path contains overlay option syntax')
    with (lower.parents[1] / 'native-profile.lock').open('rb') as lease:
        fcntl.flock(lease, fcntl.LOCK_SH | fcntl.LOCK_NB)
        mount = Path(tempfile.mkdtemp(prefix='.mount-', dir=out))
        try:
            return subprocess.run(['unshare', '-Ur', '-m', '/bin/sh', '-ec', MOUNT, 'sh',
                                   mount, lower, sys.executable, str(Path(__file__).resolve()),
                                   out, producer, '--mounted', mount]).returncode
        finally:
            # Namespace teardown unmounts all views. Never walk a mountpoint.
            mount.rmdir()


if __name__ == '__main__':
    sys.exit(main())
