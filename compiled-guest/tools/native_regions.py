"""Prepare private instruction bytes/entry metadata; Rust emits native objects.

The baseline C is consulted ONLY for continuation/patch/spin exclusions and
entry boundaries. No statements from it are translated or compiled here.
"""
import ctypes
import json
from pathlib import Path
import re
import struct
import subprocess

DEFINITION = re.compile(r'^void f_([0-9a-f]+)\(Cpu \*c\) \{', re.M)
SPECIAL = re.compile(r'rt_patch_on|rt_spin_gate|rt_guest_jump|setjmp|longjmp')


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


def build_native(compiler, generated, exefs, layout, work, cap):
    """Return native objects and linker response files, with visible tier counts."""
    outputs, wraps = [], []
    patch_header = (generated / 'patches.h').read_text()
    patches = re.findall(r'X\((0x[0-9a-f]+)ull, (0x[0-9a-f]+)u, '
                         r'(0x[0-9a-f]+)u\)', patch_header)
    for module in layout:
        name = module['name']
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
        spans = []
        excluded = 0
        # Bound compilation work, not guest execution. Every unselected entry
        # remains the real baseline function in the existing dispatch table.
        for chunk in manifest['chunks']:
            source = (generated / name / chunk).read_text()
            matches = list(DEFINITION.finditer(source))
            for i, match in enumerate(matches):
                entry = int(match[1], 16)
                end = ends[entry]
                body = source[match.end():matches[i+1].start() if i+1 < len(matches) else len(source)]
                if end-entry > 1024 or SPECIAL.search(body):
                    excluded += 1
                    continue
                spans.append(f'{entry:x} {end:x}\n')
            if len(spans) >= cap * 4:
                break
        prefix = work / ('native-' + name)
        image_path = prefix.with_suffix('.image')
        span_path = prefix.with_suffix('.spans')
        obj = prefix.with_suffix('.o')
        rsp = prefix.with_suffix('.wraps')
        report = prefix.with_suffix('.report')
        image_path.write_bytes(image)
        span_path.write_text(''.join(spans))
        subprocess.run([str(compiler), str(image_path), f'{base:x}',
                        str(span_path), str(obj), str(rsp), str(report), str(cap)], check=True)
        print(f'{name}: native candidates={len(spans)} '
              f'baseline size/continuation exclusions={excluded}', flush=True)
        outputs.append(obj)
        wraps.append(rsp)
    return outputs, wraps
