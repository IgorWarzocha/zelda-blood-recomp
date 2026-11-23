#!/usr/bin/env python3
"""Resolve exact linked guest instruction origins without instrumenting execution."""
import argparse
from bisect import bisect_right
from contextlib import ExitStack
import json
import mmap
from pathlib import Path
import struct

from native_emission import SOURCE_MAP, digest
from text_layout import inspect

ROW = struct.Struct('<QIIQ')


class Locations:
    def __init__(self, directory, descriptor, stack):
        path = directory / descriptor['path']
        if digest(path) != descriptor['sha256']:
            raise ValueError(f'compiler origin map identity mismatch: {path}')
        with path.open('rb') as f:
            self.data = stack.enter_context(mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ))
        if self.data[:len(SOURCE_MAP)] != SOURCE_MAP:
            raise ValueError(f'unsupported compiler origin schema: {path}')
        self.count, leftover = divmod(len(self.data) - len(SOURCE_MAP), ROW.size)
        if not self.count or leftover:
            raise ValueError(f'incomplete compiler origin map: {path}')

    def resolve(self, entry, offset, core_size):
        """Compiler emits rows in region entry order, then native offset order."""
        lo, hi = 0, self.count
        key = (entry, offset)
        while lo < hi:
            mid = (lo + hi) // 2
            origin = ROW.unpack_from(self.data, len(SOURCE_MAP) + ROW.size * mid)
            if origin[:2] <= key:
                lo = mid + 1
            else:
                hi = mid
        if lo == 0:
            return None
        owner, start, end, pc = ROW.unpack_from(
            self.data, len(SOURCE_MAP) + ROW.size * (lo - 1)
        )
        if owner != entry:
            return None
        if not start < end <= core_size or pc & 3:
            raise ValueError(f'compiler origin extent disagrees with linked core {entry:#x}')
        return {'guest_pc': pc, 'core_offsets': [start, end]} if offset < end else None


def file_identity(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def owner_identity(row, build_id, linked_file):
    if row.get('identity_source') == 'loaded-elf-notes':
        return 'loaded-elf-notes' if row.get('build_id') == build_id else None
    # An existing-process attachment can sample with perf but be denied
    # /proc/PID/mem. Require the captured mapping's unchanged original file,
    # not the current contents of a coincidentally matching pathname.
    mapped_file = tuple(row.get(key) for key in (
        'file_device', 'inode', 'size', 'mtime_ns', 'ctime_ns'))
    if mapped_file == linked_file and row.get('file_build_id') == build_id:
        return 'unchanged-mapped-elf'
    return None


def captured_vmas(capture, product, image, linked_file, ips):
    manifest = json.loads((capture / 'run.json').read_text())['native_code']
    if manifest['sha256'] != product['linked']['sha256']:
        raise ValueError('run did not select this guest library')
    profile = capture / 'cpu-profile-private'
    raw = json.loads((profile / 'maps-at-trigger-private.json').read_text())
    sync = json.loads((profile / 'synchronization.json').read_text())
    if raw['status'] != 'captured' or raw['pid'] != sync['pid']:
        raise ValueError('no matching live map capture')
    maps = []
    for row in raw['executable_owners']:
        if row['path'] == manifest['path'] and row['permissions'] == 'r-xp':
            if identity := owner_identity(row, image.build_id, linked_file):
                maps.append((row, identity))
    rx = image.rx
    for ip in ips:
        candidates = [(owner, identity) for owner, identity in maps
                      if owner['start'] <= ip < owner['end']]
        if len(candidates) != 1:
            raise ValueError(f'sample {ip:#x} has no unique captured RX owner for this ELF')
        owner, identity = candidates[0]
        offset = ip - owner['start'] + owner['file_offset']
        if not rx.p_offset <= offset < rx.p_offset + rx.p_filesz:
            raise ValueError(f'sample {ip:#x} does not map to linked file-backed RX')
        yield offset - rx.p_offset + rx.p_vaddr, identity


def origins(receipt, dso, vmas, ips, capture):
    product = json.loads(receipt.read_text())
    if product.get('schema') != 1 or product['backend'] != 'rust-native':
        raise ValueError('instruction provenance requires a strict native Rust artifact')
    linked_file = file_identity(dso.stat())
    if digest(dso) != product['linked']['sha256']:
        raise ValueError('ELF bytes do not match the product receipt')
    image = inspect(dso)
    if image.build_id != product['linked']['build_id'] or file_identity(dso.stat()) != linked_file:
        raise ValueError('ELF build ID does not match the product receipt')
    identity = None
    if capture is not None:
        vmas, identity = zip(*captured_vmas(capture, product, image, linked_file, ips))
    spans = sorted((start, start + size, name) for name, (start, size) in image.functions.items())
    if any(left[1] > right[0] for left, right in zip(spans, spans[1:])):
        raise ValueError('linked guest function extents overlap')
    starts = [span[0] for span in spans]
    maps = {}
    results = []
    with ExitStack() as stack:
        for index, vma in enumerate(vmas):
            pos = bisect_right(starts, vma) - 1
            row = {'vma': vma, 'route': 'outside-guest-symbols'}
            if capture is not None:
                row['sample_ip'] = ips[index]
                row['sample_owner'] = identity[index]
            if pos >= 0 and vma < spans[pos][1]:
                start, end, name = spans[pos]
                prefix, _, address = name.rpartition('_')
                entry = int(address, 16)
                row.update(entry=entry, symbol=name, offset=vma - start,
                           route='entry-abi' if prefix == 'f' else 'native-core')
                if prefix == 'cg_core':
                    modules = product['source_maps']
                    module = [key for key, value in modules.items()
                              if value['base'] <= entry < value['base'] + value['size']]
                    if len(module) != 1:
                        raise ValueError(f'linked core {name} has no unique original module')
                    module = module[0]
                    if module not in maps:
                        maps[module] = Locations(receipt.parent, modules[module], stack)
                    row['module'] = module
                    row['origin'] = maps[module].resolve(entry, vma - start, end - start)
            results.append(row)
    return {'linked': product['linked'], 'execution_manifest': product['manifest'],
            'sample_owners_verified': capture is not None, 'origins': results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('product', type=Path, help='private execution-product.json from link_guest')
    parser.add_argument('dso', type=Path, help='matching unstripped linked guest ELF')
    at = parser.add_mutually_exclusive_group(required=True)
    at.add_argument('--elf-vma', nargs='+', type=lambda s: int(s, 16))
    at.add_argument('--sample-ip', nargs='+', type=lambda s: int(s, 16))
    parser.add_argument('--capture', type=Path, help='run with matching live executable-owner maps')
    args = parser.parse_args()
    if (args.sample_ip is None) != (args.capture is None):
        parser.error('--sample-ip and --capture are required together')
    print(json.dumps(origins(args.product, args.dso, args.elf_vma, args.sample_ip, args.capture),
                     indent=2))


if __name__ == '__main__':
    main()
