#!/usr/bin/env python3
"""Inspect retained native calls and compile bounded whole real call chains.

Inputs are original native-*.image/.spans/.entries and matching layout.json.
Only summary.json is shareable. All other output stays with the private inputs.
This checks native coverage and relocatable objects, never runtime throughput.
"""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
import time

from compare_native_coverage import compile_regions, identity, run


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'inventory', 'inputs', 'layout', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--regions-per-module', type=int, default=24)
    parser.add_argument('--budget-seconds', type=float, default=60)
    parser.add_argument('--readelf', default='readelf')
    args = parser.parse_args()
    if not 2 <= args.regions_per_module <= 64 or not 0 < args.budget_seconds <= 60:
        parser.error('regions per module must be 2..64 and shared budget at most 60 seconds')
    started = time.monotonic()
    deadline = started + args.budget_seconds
    args.out.mkdir(parents=True, exist_ok=False)
    record = {'status': 'incomplete', 'modules': {}}
    try:
        layout = json.loads(args.layout.read_text())
        if not layout or len(layout) > 4:
            raise ValueError('expected one to four original native modules')
        originals = {args.layout: identity(args.layout)}
        inventory, totals = Counter(), {label: Counter() for label in ('baseline', 'candidate')}
        retained, selected, modules = 0, 0, set()
        for module in layout:
            name = module['name']
            if not re.fullmatch('[a-z][a-z0-9_]*', name) or name in modules:
                raise ValueError('invalid or duplicate original module name')
            modules.add(name)
            base = int(module['base'], 0) if isinstance(module['base'], str) else module['base']
            source = {'base': base, 'image': str(args.inputs.resolve() / f'native-{name}.image')}
            paths = {suffix: args.inputs.resolve() / f'native-{name}.{suffix}'
                     for suffix in ('image', 'spans', 'entries')}
            originals.update((path, identity(path)) for path in paths.values())
            directory = args.out / name
            directory.mkdir()
            sample = directory / 'selected.spans'
            command = [str(args.inventory.resolve()), source['image'], f'{base:x}',
                       str(paths['spans']), str(paths['entries']), str(sample),
                       str(args.regions_per_module)]
            result = run(command, directory / 'inventory', deadline)
            if result.returncode:
                raise RuntimeError(f'{name} inventory failed; inspect private inventory.stderr')
            counts = json.loads(result.stdout)
            inventory.update(counts)
            retained += counts['retained_entries']
            regions = []
            for line in sample.read_text().splitlines():
                entry, _ = (int(value, 16) for value in line.split())
                regions.append((name, entry, line, []))
            if len(regions) != counts['selected_whole_regions']:
                raise ValueError('sample inventory disagrees with whole original spans')
            selected += len(regions)
            record['modules'][name] = {'inventory': counts, 'inventory_command': command}
            if not regions:
                continue
            expected = {f'f_{region[1]:x}' for region in regions}
            if not expected <= set(paths['entries'].read_text().splitlines()):
                raise ValueError('sample displaced the retained native inventory')
            pair = {label: compile_regions(getattr(args, label).resolve(), label, source,
                    regions, directory, args.readelf, deadline) for label in ('baseline', 'candidate')}
            for label, compiled in pair.items():
                if set(compiled['entries']) != expected:
                    raise ValueError(f'{label} changed the selected retained entry inventory')
                totals[label].update(compiled['sites'])
            relocs = run([args.readelf, '--relocs', '--wide', str(directory / 'candidate.o')],
                         directory / 'candidate-relocs', deadline)
            if relocs.returncode or 'cg_native_leaf_admit' not in relocs.stdout:
                raise ValueError('candidate did not emit guarded native leaf calls')
            record['modules'][name]['compiled'] = pair
        if not selected or not totals['candidate']['direct_leaf_calls']:
            raise ValueError('retained inputs contain no emitted direct native leaf calls')
        if any(identity(path) != before for path, before in originals.items()):
            raise ValueError('original retained native inputs changed during comparison')
        summary = {'status': 'passed', 'retained_entry_inventory_unchanged': True,
                   'retained_entries_revalidated': retained, 'inventory': inventory,
                   'selected_whole_regions': selected, 'static_instruction_sites': totals,
                   'selection': 'whole retained transitive call chains, then native leaf pairs per module',
                   'runtime_execution': False, 'speedup_measured': False}
        (args.out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
        record['status'] = 'passed'
        print(json.dumps(summary, indent=2))
        return 0
    except (OSError, ValueError, RuntimeError, TimeoutError, subprocess.TimeoutExpired) as error:
        record['error'] = str(error)
        print(str(error))
        return 1
    finally:
        record['budget_elapsed_seconds'] = time.monotonic() - started
        (args.out / 'private-comparison.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    raise SystemExit(main())
