#!/usr/bin/env python3
"""Read two real immutable source envelopes and summarize closed-entry guards."""
import hashlib
import json
import pathlib
import resource
import struct

resource.setrlimit(resource.RLIMIT_AS, (1024**3, 1024**3))
resource.setrlimit(resource.RLIMIT_CPU, (15, 15))
ROOT = pathlib.Path('/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source')
SOURCES = [
    '973d194235dbc8f9a96a1a6db70e0bac43c22dd390d8bac863103d49188c4732',
    '523d6ce3936e69bde7d9688c462221e01aacb62b7f944edaeb81d542b46d81b7',
]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def bits(word, start, size):
    return (int.from_bytes(struct.pack('<4I', *word), 'little') >> start) & ((1 << size) - 1)


def direct_target(index, word):
    opcode = word[0] & 0xfff
    low = word[1] & (0xfffffffc if opcode == 0x947 else 0xffffffff)
    relative = low | ((word[2] & 0x3ffff) << 32)
    if relative & (1 << 49):
        relative -= 1 << 50
    target = index * 16 + 16 + relative
    assert target >= 0 and target % 16 == 0
    return target // 16


rows = []
for source in SOURCES:
    link = (ROOT / 'native-direct' / (source + '.origin')).read_bytes()
    assert len(link) == 136 and link[:8] == b'TKNDIR02'
    assert digest(link[:-32]) == link[-32:].hex() and link[8:40].hex() == source
    original = link[40:72].hex()
    raw = (ROOT / 'originals' / (original + '.source')).read_bytes()
    assert raw[:8] == b'TKNOR001' and digest(raw[:-32]) == raw[-32:].hex()
    assert raw[8:40].hex() == original
    control_size, code_size, task_size = struct.unpack_from('<QQQ', raw, 40)
    assert len(raw) == 72 + control_size + code_size + task_size + 32
    control = raw[72:72 + control_size]
    code = raw[72 + control_size:72 + control_size + code_size]
    length = struct.unpack_from('<I', control, 0x38)[0]
    constants_start, constants_end = struct.unpack_from('<II', control, 0x40)
    words = list(struct.iter_unpack('<4I', code[128:length]))
    constants = code[constants_start:constants_end]
    targets = {0} | {n[0] >> 4 for n in struct.iter_unpack('<I', constants) if n[0] >> 4 < len(words)}
    branches = {direct_target(i, w) for i, w in enumerate(words)
                if w[0] & 0xfff in (0x944, 0x947)
                and not (w[0] & 0xfff == 0x947 and w[1] & 3 == 2)}
    assert all(t < len(words) for t in branches)
    noinc, indirects = [], []
    for i, word in enumerate(words):
        opcode = word[0] & 0xfff
        if opcode == 0x944:
            noinc.append(dict(site=i * 16, predicate=bits(word, 12, 4),
                              target=direct_target(i, word) * 16, fall=(i + 1) * 16,
                              bare_word0=word[0] & ~0xf000 == 0x944,
                              bare_noinc_mode=word[2] & ~0x3ffff == 0x03c00000))
        if opcode not in (0x949, 0x958, 0x950):
            continue
        reg = bits(word, 24, 8)
        loads = [j for j in range(i) if words[j][0] & 0xfff == 0xb82
                 and bits(words[j], 16, 8) == reg]
        load = loads[-1] if loads else None
        producer = words[load] if load is not None else None
        indirects.append(dict(site=i * 16, opcode=hex(opcode), register=reg,
                              load_site=None if load is None else load * 16,
                              load_guard=None if producer is None else bits(producer, 12, 4),
                              load_bank=None if producer is None else bits(producer, 54, 5),
                              load_type=None if producer is None else bits(producer, 73, 3),
                              load_mode=None if producer is None else bits(producer, 78, 2),
                              between=[] if load is None else [dict(opcode=hex(w[0] & 0xfff), dest=bits(w, 16, 8)) for w in words[load + 1:i]],
                              entries_after_load_through_indirect=[] if load is None else sorted(t * 16 for t in targets | branches if load < t <= i)))
    rows.append(dict(source=source, original=original, original_file_sha256=digest(raw),
                     guest_instructions=len(words), code_bytes=code_size,
                     C1_offset=constants_start, C1_bytes=len(constants), C1_sha256=digest(constants),
                     C1_valid_targets=len(targets), direct_targets=len(branches),
                     noinc_transfers=noinc, indirects=indirects))
print(json.dumps(rows, sort_keys=True))
