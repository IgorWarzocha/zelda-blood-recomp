#!/usr/bin/env python3
"""Compare native lowering of bounded original guest regions without executing them.

Inputs are the private .image/.spans files produced by build_native and the
matching generated layout.json. Selected spans stay whole and byte-identical.
All outputs except summary.json contain private source identity or addresses.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import time


CATEGORIES = ('load', 'store', 'cas', 'tls_read', 'tls_write')


def identity(path):
    stat = path.stat()
    return (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)


def categories(data):
    found = set()
    for (word,) in struct.iter_unpack('<I', data):
        if word & 0x3fbffc00 == 0x089ffc00:
            found.add('load' if word & (1 << 22) else 'store')
        if word & 0x3fa07c00 == 0x08a07c00:
            found.add('cas')
        if word & ~0x1f in (0xd53bd040, 0xd53bd060):
            found.add('tls_read')
        if word & ~0x1f == 0xd51bd040:
            found.add('tls_write')
    return found


def select(inputs, layout_path, limit, deadline):
    buckets = {kind: [] for kind in CATEGORIES}
    sources, scanned, complete = {}, 0, True
    layout = json.loads(layout_path.read_text())
    for module in layout:
        name = module['name']
        if not re.fullmatch('[a-z][a-z0-9_]*', name):
            raise ValueError('invalid module name in original layout')
        image_path = inputs / f'native-{name}.image'
        spans_path = inputs / f'native-{name}.spans'
        if not image_path.exists() and not spans_path.exists():
            continue
        base = int(module['base'], 0) if isinstance(module['base'], str) else module['base']
        image = image_path.read_bytes()
        spans = spans_path.read_text()
        sources[name] = {
            'base': base, 'image': str(image_path), 'spans': str(spans_path),
            'image_sha256': hashlib.sha256(image).hexdigest(),
            'spans_sha256': hashlib.sha256(spans.encode()).hexdigest(),
            'identities': [identity(image_path), identity(spans_path)],
        }
        view = memoryview(image)
        for line in spans.splitlines():
            if time.monotonic() >= deadline:
                complete = False
                break
            bounds = line.split()
            if len(bounds) != 2:
                raise ValueError(f'invalid original span in {name}')
            start, end = (int(value, 16) for value in bounds)
            if start & 3 or end & 3 or not base <= start < end <= base + len(image):
                raise ValueError(f'original span outside {name} image')
            scanned += 1
            kinds = categories(view[start - base:end - base])
            region = (name, start, line, sorted(kinds))
            for kind in kinds:
                if len(buckets[kind]) < limit:
                    buckets[kind].append(region)
        if not complete:
            break
    selected, seen = {}, set()
    # Round-robin prevents numerous TLS sites from hiding rarer atomic forms.
    for index in range(limit):
        for kind in CATEGORIES:
            if index >= len(buckets[kind]):
                continue
            region = buckets[kind][index]
            key = region[:2]
            if key in seen:
                continue
            seen.add(key)
            selected.setdefault(region[0], []).append(region)
            if len(seen) == limit:
                return sources, selected, scanned, complete
    return sources, selected, scanned, complete


def run(command, prefix, deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError('shared comparison budget exhausted')
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=remaining)
    except subprocess.TimeoutExpired as error:
        for suffix, output in (('.stdout', error.stdout), ('.stderr', error.stderr)):
            if isinstance(output, bytes):
                output = output.decode(errors='replace')
            prefix.with_suffix(suffix).write_text(output or '')
        raise
    prefix.with_suffix('.stdout').write_text(result.stdout)
    prefix.with_suffix('.stderr').write_text(result.stderr)
    return result


def compile_regions(binary, label, source, regions, directory, readelf, deadline):
    prefix = directory / label
    spans_path = directory / 'selected.spans'
    spans_path.write_text(''.join(region[2] + '\n' for region in regions))
    obj, entries, report = (prefix.with_suffix(suffix) for suffix in ('.o', '.entries', '.report'))
    command = [str(binary), source['image'], f"{source['base']:x}", str(spans_path),
               str(obj), str(entries), str(report), str(len(regions))]
    result = run(command, prefix, deadline)
    if result.returncode:
        if result.returncode == 1 and result.stderr.strip() == 'no native-capable guest entries':
            return {'entries': [], 'sites': {}, 'status': 'no_capable_regions', 'command': command}
        raise RuntimeError(f'{label} native-object failed; inspect {prefix}.stderr')
    selected = entries.read_text().splitlines()
    allowed = {f'f_{region[1]:x}' for region in regions}
    if not selected or len(set(selected)) != len(selected) or not set(selected) <= allowed:
        raise ValueError(f'{label} returned an invalid region inventory')
    header = obj.read_bytes()[:64]
    if (len(header) != 64 or header[:7] != b'\x7fELF\x02\x01\x01'
            or struct.unpack_from('<HH', header, 16) != (1, 62)):
        raise ValueError(f'{label} did not create an x86-64 relocatable object')
    elf = run([readelf, '--file-header', '--symbols', '--wide', str(obj)],
              directory / f'{label}-readelf', deadline)
    if elf.returncode:
        raise ValueError(f'{label} object failed readelf inspection')
    symbols = set(re.findall(r'\bFUNC\s+GLOBAL\s+\S+\s+\S+\s+(f_[0-9a-f]+)\s*$',
                             elf.stdout, re.M))
    if symbols != set(selected):
        raise ValueError(f'{label} object exports disagree with its selected entries')
    text = report.read_text()
    count = re.search(r'native-cranelift functions=(\d+)', text)
    sites = re.search(r'static sites=RegionCoverage \{([^}]+)\}', text)
    if count is None or int(count[1]) != len(selected) or sites is None:
        raise ValueError(f'{label} native report disagrees with its inventory')
    return {'entries': selected, 'sites': {k: int(v) for k, v in
            re.findall(r'(\w+): (\d+)', sites[1])}, 'status': 'compiled', 'command': command,
            'object_bytes': obj.stat().st_size, 'object_sha256': hashlib.sha256(obj.read_bytes()).hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'inputs', 'layout', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--regions', type=int, default=64)
    parser.add_argument('--budget-seconds', type=float, default=60)
    parser.add_argument('--readelf', default='readelf')
    args = parser.parse_args()
    if not 1 <= args.regions <= 256 or not 0 < args.budget_seconds <= 60:
        parser.error('regions must be 1..256 and the shared budget must be at most 60 seconds')
    started = time.monotonic()
    deadline = started + args.budget_seconds
    args.out.mkdir(parents=True, exist_ok=False)
    record = {'status': 'incomplete', 'elapsed_is_budget_accounting_not_a_speed_measurement': True,
              'layout_sha256': hashlib.sha256(args.layout.read_bytes()).hexdigest()}
    try:
        sources, selected, scanned, complete = select(
            args.inputs.resolve(), args.layout, args.regions,
            min(deadline, started + min(10, args.budget_seconds / 3)))
        if not selected:
            raise ValueError('no original spans contain the expanded native instruction subset')
        record.update(sources=sources, selected_regions=selected, modules={})
        totals = {label: Counter() for label in ('baseline', 'candidate')}
        admitted = Counter()
        new, regressed = 0, 0
        for name, regions in selected.items():
            directory = args.out / name
            directory.mkdir()
            pair = {label: compile_regions(getattr(args, label).resolve(), label,
                    sources[name], regions, directory, args.readelf, deadline)
                    for label in ('baseline', 'candidate')}
            record['modules'][name] = pair
            for label, result in pair.items():
                totals[label].update(result['sites'])
                admitted[label] += len(result['entries'])
            before, after = (set(pair[label]['entries']) for label in ('baseline', 'candidate'))
            new += len(after - before)
            regressed += len(before - after)
        for source in sources.values():
            if [identity(Path(source[key])) for key in ('image', 'spans')] != source['identities']:
                raise ValueError('original inputs changed during compilation')
        summary = {'status': 'passed' if new and not regressed else 'no_coverage_gain_or_regression',
                   'original_spans_scanned': scanned, 'scan_complete': complete,
                   'selected_whole_regions': sum(map(len, selected.values())),
                   'admitted_regions': dict(admitted), 'new_regions': new,
                   'regressed_regions': regressed, 'static_instruction_sites': totals,
                   'runtime_execution': False, 'speedup_measured': False}
        (args.out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
        record['status'] = summary['status']
        print(json.dumps(summary, indent=2))
        return 0 if summary['status'] == 'passed' else 2
    except (OSError, ValueError, RuntimeError, TimeoutError, subprocess.TimeoutExpired) as error:
        record['error'] = str(error)
        print(str(error))
        return 1
    finally:
        record['budget_elapsed_seconds'] = time.monotonic() - started
        (args.out / 'private-comparison.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    raise SystemExit(main())
