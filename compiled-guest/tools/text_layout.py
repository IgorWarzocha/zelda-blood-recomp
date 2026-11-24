"""Qualify a perf-derived guest text order and its two lld products."""

from bisect import bisect_right
from collections import Counter
from contextlib import contextmanager
from dataclasses import dataclass
from hashlib import file_digest
import json
from pathlib import Path
import re
import subprocess

from elftools.elf.elffile import ELFFile


HUGE = 2 * 1024 * 1024
# Keep in step with the loader's private resident RX budget.
HOT_RX_MAX_PAGES = 16
SHN_XINDEX = 0xffff
ALIGN_LINK = ['-Wl,-z,max-page-size=0x200000', '-Wl,-z,separate-loadable-segments',
              '-Wl,-z,text', '-Wl,--build-id=sha1', '-Wl,--no-relax', '-Wl,--icf=none']
GUEST_SYMBOL = re.compile(r'(?:f_|cg_core_)[0-9a-f]+')
OBSERVER_SYMBOLS = {'cg_install_observer', 'bridge_observed_call'}
SAMPLE = re.compile(r'\s*(\d+)/(\d+)\s+(\d+)\.(\d{9}):\s+cpu-clock:u:\s*'
                    r'([0-9a-f]+)\s+\((.*)\)\s*')


class NoLayoutBenefit(ValueError):
    pass


def read_json(path):
    return json.loads(path.read_text())


def private_write(path, value):
    path.touch(mode=0o600, exist_ok=False)
    path.write_text(value)


def companion_path(dso):
    return dso.with_suffix('.so.hot-rx')


def hot_rx_admission(receipt):
    """One bounded ordered prefix; the unordered member never gets a sidecar."""
    ordered, control = receipt['ordered'], receipt['unordered']
    pages = ordered['prefix_90pct_2mib_pages']
    if (type(pages) is not int or not 1 <= pages <= HOT_RX_MAX_PAGES
            or pages >= control['prefix_90pct_2mib_pages']
            or pages * HUGE >= ordered['rx_size']
            or not 0 < receipt['matched_samples'] <= receipt['profile']['function_samples']):
        return None
    fields = (ordered['rx_file_offset'], ordered['rx_vaddr'], ordered['rx_size'], pages * HUGE)
    return f"ZELDAHOT01 {ordered['sha256']} {ordered['build_id']} " + ' '.join(f'{n:x}' for n in fields) + '\n'


@dataclass(frozen=True)
class Image:
    build_id: str
    rx: object
    functions: dict


def inspect(path, aligned=False, *, ordinary_native=False):
    with path.open('rb') as file:
        elf = ELFFile(file)
        if (elf.elfclass != 64 or not elf.little_endian or elf['e_type'] != 'ET_DYN'
                or elf['e_machine'] != 'EM_X86_64'):
            raise ValueError('layout requires a Linux x86-64 shared object')
        loads = list(elf.iter_segments(type='PT_LOAD'))
        executable = [segment for segment in loads if segment['p_flags'] & 1]
        if len(executable) != 1 or executable[0]['p_flags'] != 5:
            raise ValueError('layout requires exactly one read/execute PT_LOAD and no W+X')
        rx = executable[0].header
        if aligned:
            # Future whole-PMD experiments must not share endpoints with any writable load.
            if (rx.p_align < HUGE or rx.p_vaddr % HUGE or rx.p_offset % HUGE
                    or rx.p_filesz != rx.p_memsz):
                raise ValueError('layout linker did not isolate a 2 MiB-aligned file-backed RX load')
            rx_end = ((rx.p_vaddr + rx.p_memsz + HUGE - 1) // HUGE) * HUGE
            if any(s['p_flags'] & 2 and s['p_vaddr'] < rx_end
                   and s['p_vaddr'] + s['p_memsz'] > rx.p_vaddr for s in loads):
                raise ValueError('writable load overlaps the aligned RX envelope')
            stack = list(elf.iter_segments(type='PT_GNU_STACK'))
            if len(stack) != 1 or stack[0]['p_flags'] & 1:
                raise ValueError('layout product has no non-executable stack declaration')
            for dynamic in elf.iter_segments(type='PT_DYNAMIC'):
                if any(tag['d_tag'] == 'DT_TEXTREL'
                       or (tag['d_tag'] == 'DT_FLAGS' and tag['d_val'] & 4)
                       for tag in dynamic.iter_tags()):
                    raise ValueError('layout product requires dynamic text relocations')
        ids = {note['n_desc'] for s in elf.iter_segments(type='PT_NOTE')
               for note in s.iter_notes()
               if note['n_name'] == 'GNU' and note['n_type'] == 'NT_GNU_BUILD_ID'}
        table = elf.get_section_by_name('.symtab')
        if len(ids) != 1 or table is None:
            raise ValueError('layout requires an exact build ID and the original symbol table')
        functions = {}
        for symbol in table.iter_symbols():
            name = symbol.name
            if ordinary_native and name in OBSERVER_SYMBOLS and symbol['st_shndx'] != 'SHN_UNDEF':
                raise ValueError(f'native layout excludes original-call observer code in {path}')
            if not GUEST_SYMBOL.fullmatch(name):
                continue
            start, size = symbol['st_value'], symbol['st_size']
            if (symbol['st_info']['type'] != 'STT_FUNC' or not size
                    or not rx.p_vaddr <= start < start + size <= rx.p_vaddr + rx.p_filesz):
                continue
            if name in functions:
                raise ValueError(f'ambiguous guest function: {name}')
            functions[name] = start, size
        if not functions:
            raise ValueError('layout found no guest functions in the RX load')
        return Image(ids.pop(), rx, functions)


def verify_native_objects(paths):
    for path in paths:
        with path.open('rb') as file:
            elf = ELFFile(file)
            sections = elf.num_sections()
            table = elf.get_section_by_name('.symtab')
            extended = elf.get_section_by_name('.symtab_shndx')
            if (extended is not None and (extended['sh_type'] != 'SHT_SYMTAB_SHNDX'
                    or extended['sh_link'] != elf.get_section_index('.symtab'))):
                raise ValueError(f'invalid extended symbol section indices: {path}')
            functions = Counter()
            for number, symbol in enumerate(table.iter_symbols()):
                if not GUEST_SYMBOL.fullmatch(symbol.name):
                    continue
                index = symbol['st_shndx']
                # The native main object can exceed ELF's 16-bit section index range.
                if index in (SHN_XINDEX, 'SHN_XINDEX'):
                    if extended is None:
                        raise ValueError(f'missing extended symbol section indices: {path}')
                    index = extended.get_section_index(number)
                functions[index] += 1
            if (not functions or any(count != 1 or not isinstance(index, int)
                                     or not 0 < index < sections
                                     or not elf.get_section(index)['sh_flags'] & 4
                                     for index, count in functions.items())):
                raise ValueError(f'native object lacks independent guest executable sections: {path}')


@contextmanager
def sample_stream(raw):
    command = ['perf', 'script', '-i', raw, '-G', '--no-inline', '--no-demangle', '--ns',
               '-F', 'pid,tid,time,event,ip,dso']
    with subprocess.Popen(command, stdout=subprocess.PIPE, text=True) as process:
        try:
            yield process.stdout
        except BaseException:
            if process.poll() is None:
                process.terminate()
            process.wait()
            raise
        if code := process.wait():
            raise subprocess.CalledProcessError(code, command)


def capture_profile(capture, dso, *, ordinary_native=False):
    """Count sampled leaf IPs only, from the original bounded raw recording."""
    run = read_json(capture / 'run.json')
    profile = capture / 'cpu-profile-private'
    maps = read_json(profile / 'maps-at-trigger-private.json')
    sync = read_json(profile / 'synchronization.json')
    raw = profile / 'perf.data'
    original = run['native_code']
    with dso.open('rb') as source:
        sha = file_digest(source, 'sha256').hexdigest()
    if sha != original['sha256']:
        raise ValueError('profile DSO bytes do not match the run manifest')
    image = inspect(dso, ordinary_native=ordinary_native)
    build_ids = subprocess.check_output(['perf', 'buildid-list', '-i', raw], text=True)
    recorded = {fields[0] for line in build_ids.splitlines()
                if len(fields := line.split(maxsplit=1)) == 2 and fields[1] == original['path']}
    owners = [owner for owner in maps['executable_owners'] if owner['path'] == original['path']]
    if (recorded != {image.build_id} or len(owners) != 1
            or maps['status'] != 'captured' or maps['pid'] != sync['pid']
            or maps['process_start_ticks'] != sync['process_start_ticks']
            or maps['clock'] != sync['clock']):
        raise ValueError('profile recording does not identify one exact DSO owner')
    owner = owners[0]
    rx = image.rx
    if (owner.get('identity_source') != 'loaded-elf-notes'
            or owner.get('build_id') != image.build_id or owner['permissions'] != 'r-xp'
            or owner['file_offset'] != (rx.p_offset & -4096)
            or owner['end'] - owner['start'] != ((rx.p_offset + rx.p_filesz + 4095) & -4096)
                                               - owner['file_offset']):
        raise ValueError('profile mapping does not match the live exact RX segment')
    if sync['clock'] != 'CLOCK_MONOTONIC' or sync['cpu_event'] != 'cpu-clock:u':
        raise ValueError('layout requires a bounded monotonic cpu-clock:u capture')
    begin, end = sync['sample_begin_ns'], sync['sample_end_ns']
    if not (isinstance(begin, int) and isinstance(end, int) and 0 < begin < end):
        raise ValueError('invalid profile interval')
    stats = subprocess.check_output(['perf', 'report', '--stats', '--stdio', '-i', raw],
                                    text=True)
    if not re.search(r'^\s*SAMPLE events:\s+[1-9]', stats, re.M) or re.search(
            r'^\s*LOST(?:_SAMPLES)? events:\s+[1-9]', stats, re.M):
        raise ValueError('perf profile lacks samples or contains lost records')
    # Restrict to identified guest execution workers. Do not infer thread
    # names from sampled symbols or count any addresses in callchains.
    tids = {thread['tid'] for thread in maps['thread_snapshot']['threads']
            if thread['status'] == 'captured' and thread['process_id'] == sync['pid']
            and re.fullmatch(r'guest-\d+', thread['name'])}
    spans = sorted((start, start + size, name)
                   for name, (start, size) in image.functions.items())
    if any(left[1] > right[0] for left, right in zip(spans, spans[1:])):
        raise ValueError('ambiguous overlapping guest function extents in profile DSO')
    starts = [span[0] for span in spans]
    counts = Counter()
    direct = outside = 0
    with sample_stream(raw) as stream:
        for line in stream:
            row = SAMPLE.fullmatch(line)
            if not row or int(row[1]) != sync['pid'] or int(row[2]) not in tids:
                continue
            if not begin <= int(row[3]) * 10**9 + int(row[4]) < end or row[6] != original['path']:
                continue
            ip = int(row[5], 16)
            offset = ip - owner['start'] + owner['file_offset']
            if not (owner['start'] <= ip < owner['end'] and rx.p_offset <= offset < rx.p_offset + rx.p_filesz):
                outside += 1
                continue
            direct += 1
            vma = offset - rx.p_offset + rx.p_vaddr
            pos = bisect_right(starts, vma) - 1
            if pos >= 0 and vma < spans[pos][1]:
                counts[spans[pos][2]] += 1
    if outside or not counts:
        raise ValueError(f'profile has {sum(counts.values())} eligible guest samples '
                         f'and {outside} DSO IPs outside its exact map')
    receipt = dict(run=str(capture.resolve()), dso_sha256=sha, dso_build_id=image.build_id,
                   sample_begin_ns=begin, sample_end_ns=end, guest_tids=len(tids),
                   direct_dso_samples=direct, function_samples=sum(counts.values()))
    return image, counts, receipt


def order_file(work, profile, control, *, ordinary_native=False):
    original, counts, receipt = profile
    control = inspect(control, aligned=True, ordinary_native=ordinary_native)
    order = []
    for name, count in sorted(counts.items(), key=lambda item: (-item[1], item[0])):
        # A strong native shim and an identically named baseline C body are
        # different operations, even when their guest entry PC is identical.
        core = name.replace('f_', 'cg_core_', 1)
        if name in control.functions and (core in original.functions) == (core in control.functions):
            order.append((name, count))
    if not order:
        raise ValueError('no profiled functions match the retained guest products')
    path = work / 'guest-symbol-order.private.txt'
    private_write(path, ''.join(name + '\n' for name, _ in order))
    return path, order, control, receipt


def footprint(image, order):
    extents = [(image.functions[name][0] - image.rx.p_vaddr,
                image.functions[name][1], count) for name, count in order]
    total = sum(count for _, _, count in extents)
    bins = {bin_addr for start, size, _ in extents
            for bin_addr in range(start // HUGE, (start + size - 1) // HUGE + 1)}
    completed = 0
    for end, count in sorted((start + size, count) for start, size, count in extents):
        completed += count
        if completed * 10 >= total * 9:
            prefix90 = (end + HUGE - 1) // HUGE
            break
    return dict(build_id=image.build_id, rx_vaddr=image.rx.p_vaddr,
                rx_file_offset=image.rx.p_offset, rx_size=image.rx.p_filesz,
                rx_align=image.rx.p_align, function_extent_bins_2mib=len(bins),
                prefix_90pct_2mib_pages=prefix90,
                first_128mib_samples=sum(count for start, size, count in extents
                                         if start + size <= 128 * 1024 * 1024))


def verify_order(work, planned, ordered_path, control_path, *, ordinary_native=False):
    _, order, control, receipt = planned
    ordered = inspect(ordered_path, aligned=True, ordinary_native=ordinary_native)
    sizes = lambda image: {name: size for name, (_, size) in image.functions.items()}
    if sizes(control) != sizes(ordered):
        raise ValueError('reordering changed guest function symbols or sizes')
    cursor = ordered.rx.p_vaddr
    for name, _ in order:
        start, size = ordered.functions[name]
        if start < cursor:
            raise ValueError(f'lld did not place the independently ordered guest function {name}')
        cursor = start + size
    before, after = footprint(control, order), footprint(ordered, order)
    if (ordered.build_id == control.build_id
            or after['prefix_90pct_2mib_pages'] >= before['prefix_90pct_2mib_pages']):
        raise NoLayoutBenefit('ordered link did not shrink the sampled 90% RX prefix')
    for record, product in ((before, control_path), (after, ordered_path)):
        with product.open('rb') as file:
            record['sha256'] = file_digest(file, 'sha256').hexdigest()
    result = dict(profile=receipt, ordered_functions=len(order),
                  matched_samples=sum(count for _, count in order),
                  unordered=before, ordered=after)
    path = work / 'guest-text-layout.private.json'
    private_write(path, json.dumps(result, indent=2) + '\n')
    print(f'layout proof: {path}', flush=True)
    return result
