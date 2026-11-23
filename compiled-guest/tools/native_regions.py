"""Prepare private instruction bytes/entry metadata; Rust emits native objects.

The baseline C is consulted ONLY for continuation/patch/spin exclusions and
entry boundaries. No statements from it are translated or compiled here.
"""
import ctypes
from dataclasses import dataclass
import json
from pathlib import Path
import re
import struct
import subprocess

DEFINITION = re.compile(r'^void f_([0-9a-f]+)\(Cpu \*c\) \{', re.M)
SPECIAL = re.compile(r'rt_patch_on|rt_spin_gate|rt_guest_jump|setjmp|longjmp|\bswitch\s*\(|\bfb_[0-9a-f]+')


@dataclass
class NativeRegions:
    objects: list
    entries: set
    definitions: set
    header: Path
    profile_definitions: set
    profile_header: Path


def profile_ranks(path):
    ranks = {}
    if path is not None:
        for line in path.read_text().splitlines():
            match = re.fullmatch(r'(f_(?:0|[1-9a-f][0-9a-f]*))[ \t]+([1-9][0-9]*)', line)
            if match is None or match[1] in ranks:
                raise ValueError('expected unique f_<hex-pc> and positive sample count per profile line')
            ranks[match[1]] = int(match[2])
        if not ranks:
            raise ValueError('empty native entry profile')
    return ranks


def write_header(path, entries):
    marker = 'TOTK_RECOMP_' + 'GENERATED_FROM_GAME_CODE'
    path.write_text('// ' + marker + '\n#pragma once\n#include "cpu.h"\n' + ''.join(
        f'void {name}(Cpu *) __attribute__((weak, noinline));\n' for name in sorted(entries)))


def instruction_image(path, text_end):
    raw = path.read_bytes()
    if len(raw) < 0x100 or raw[:4] != b'NSO0':
        raise ValueError(f'invalid NSO: {path.name}')
    file_off, mem_off, size = struct.unpack_from('<III', raw, 0x10)
    compressed = struct.unpack_from('<I', raw, 0xC)[0] & 1
    stored = struct.unpack_from('<I', raw, 0x60)[0] if compressed else size
    data = raw[file_off:file_off + stored]
    if len(data) != stored or mem_off + size > text_end:
        raise ValueError('NSO text bounds do not match generated metadata')
    if compressed:
        lib = ctypes.CDLL('liblz4.so.1')
        decompress = lib.LZ4_decompress_safe
        decompress.argtypes = [ctypes.c_char_p, ctypes.c_void_p,
                               ctypes.c_int, ctypes.c_int]
        decompress.restype = ctypes.c_int
        out = ctypes.create_string_buffer(size)
        if decompress(data, out, stored, size) != size:
            raise ValueError('NSO text decompression failed')
        data = out.raw
    image = bytearray(text_end)
    image[mem_off:mem_off + size] = data
    return image


def build_native(compiler, generated, exefs, layout, work, cap, retain_directory=None,
                 profile=None, profile_extra=0, function_sections=False):
    """Return strong native entries and baseline definitions to recompile.

    Only declaration attributes are emitted for the baseline C boundary.
    Guest instructions are lowered exclusively by the Rust native compiler.
    """
    outputs, all_entries, definitions = [], set(), set()
    all_profile_entries, profile_definitions = set(), set()
    ranks = profile_ranks(profile)
    unknown_profile = set(ranks)
    patch_header = (generated / 'patches.h').read_text()
    patches = re.findall(r'X\((0x[0-9a-f]+)ull, (0x[0-9a-f]+)u, '
                         r'(0x[0-9a-f]+)u\)', patch_header)
    for module in layout:
        name = module['name']
        retained = set()
        if retain_directory is not None:
            retained = set((retain_directory / ('native-' + name + '.entries'))
                           .read_text().splitlines())
            if (not function_sections and len(retained) > cap
                    or any(not re.fullmatch(r'f_[0-9a-f]+', entry) for entry in retained)):
                raise ValueError('invalid retained native entry inventory or budget')
        if function_sections and (not retained or profile is not None):
            raise ValueError('layout requires an exact, nonempty retained native inventory per module')
        module_cap = len(retained) if function_sections else cap
        manifest = json.loads((generated / name / 'manifest.json').read_text())
        base = int(manifest['base'], 0)
        text_end = int(manifest['text'][1], 0)
        image = instruction_image(exefs / name, text_end - base)
        for address, original, replacement in patches:
            offset = int(address, 0) - base
            if not 0 <= offset < len(image):
                continue
            if struct.unpack_from('<I', image, offset)[0] != int(original, 0):
                raise ValueError('native image patch original mismatch')
            struct.pack_into('<I', image, offset, int(replacement, 0))
        table = (generated / name / (name + '_table.c')).read_text()
        entries = sorted({int(a, 16) for a in re.findall(
            r'^void f_([0-9a-f]+)\(Cpu \*c\);$', table, re.M)})
        if len(entries) != manifest['function_count']:
            raise ValueError('native entry metadata disagrees with manifest')
        ends = dict(zip(entries, entries[1:] + [text_end]))
        module_profile = {symbol for symbol in ranks if int(symbol[2:], 16) in ends}
        unknown_profile -= module_profile
        spans = []
        profile_spans = []
        chunks = {}
        excluded = 0
        pending = retained | module_profile
        # Bound compilation work, not guest execution. Every unselected entry
        # remains the real baseline function in the existing dispatch table.
        for chunk in manifest['chunks']:
            scan_normal = not function_sections and len(spans) < module_cap * 4
            if not scan_normal and not pending:
                break
            source = (generated / name / chunk).read_text()
            matches = list(DEFINITION.finditer(source))
            chunks[generated / name / chunk] = {'f_' + match[1] for match in matches}
            for i, match in enumerate(matches):
                symbol = 'f_' + match[1]
                priority = symbol in module_profile and symbol not in retained
                pending.discard(symbol)
                if not scan_normal and symbol not in retained and not priority:
                    continue
                entry = int(match[1], 16)
                end = ends[entry]
                body = source[match.end():matches[i+1].start() if i+1 < len(matches) else len(source)]
                wide = end-entry > 1024
                if (wide and (end-entry > 4096 or not (priority or symbol in retained))
                        or SPECIAL.search(body)):
                    excluded += 1
                    continue
                record = f'{entry:x} {end:x}' + (' wide\n' if wide else '\n')
                if priority:
                    profile_spans.append((-ranks[symbol], entry, record))
                if symbol in retained or (scan_normal and not wide):
                    spans.append(record)
        available_spans = {'f_' + span.split()[0] for span in spans}
        if not retained <= available_spans:
            raise ValueError('retained native entries excluded by current region boundaries')
        spans.sort(key=lambda span: 'f_' + span.split()[0] not in retained)
        prefix = work / ('native-' + name)
        image_path = prefix.with_suffix('.image')
        span_path = prefix.with_suffix('.spans')
        obj = prefix.with_suffix('.o')
        entries_path = prefix.with_suffix('.entries')
        report = prefix.with_suffix('.report')
        image_path.write_bytes(image)
        span_path.write_text(''.join(spans))
        command = [compiler, image_path, f'{base:x}', span_path, obj, entries_path, report,
                   str(module_cap)]
        thunk_sites = prefix.with_suffix('.thunk-sites')
        thunk_sites.unlink(missing_ok=True)
        options = ['--function-sections'] if function_sections else []
        profile_selected = set()
        if profile_spans:
            profile_path = prefix.with_suffix('.profile-spans')
            profile_entries = prefix.with_suffix('.profile-entries')
            profile_path.write_text(''.join(record for _, _, record in sorted(profile_spans)))
            subprocess.run([*command, profile_path, profile_entries, str(profile_extra),
                            *options], check=True)
            profile_selected = set(profile_entries.read_text().splitlines())
        else:
            subprocess.run([*command, *options], check=True)
        if not thunk_sites.is_file():
            raise ValueError('missing native thunk-site receipt; rebuild --native-compiler from this checkout')
        selected = set(entries_path.read_text().splitlines())
        if not selected or any(not re.fullmatch(r'f_[0-9a-f]+', symbol) for symbol in selected):
            raise ValueError('invalid native entry inventory')
        if not retained <= selected:
            raise ValueError('retained native entries rejected by current compiler')
        if function_sections and selected != retained:
            raise ValueError('layout changed the retained native entry set')
        if not profile_selected <= (selected & module_profile) - retained or len(profile_selected) > profile_extra:
            raise ValueError('invalid profile native entry inventory')
        available = set().union(*chunks.values())
        if not selected <= available or selected & all_entries:
            raise ValueError('native definitions missing or duplicated across modules')
        all_entries.update(selected)
        all_profile_entries.update(profile_selected)
        definitions.update(source for source, names in chunks.items() if names & selected)
        profile_definitions.update(source for source, names in chunks.items() if names & profile_selected)
        print(f'{name}: native candidates={len(spans)} '
              f'baseline size/continuation exclusions={excluded} '
              f'retained={len(retained)} profile={len(profile_selected)}/{len(module_profile)}',
              flush=True)
        outputs.append(obj)
    if unknown_profile:
        raise ValueError(f'profile includes {len(unknown_profile)} unknown guest entries')
    header = work / 'native-routing.h'
    profile_header = work / 'native-profile-routing.h'
    # An external caller cannot inline another translation unit's definition.
    # Only defining chunks need the extra declarations to suppress local binding.
    write_header(header, all_entries - all_profile_entries)
    if all_profile_entries:
        write_header(profile_header, all_profile_entries)
    print(f'native routing: strong entries={len(all_entries)} '
          f'baseline definition chunks requiring weak/noinline rebuild={len(definitions)}', flush=True)
    return NativeRegions(outputs, all_entries, definitions, header, profile_definitions, profile_header)
