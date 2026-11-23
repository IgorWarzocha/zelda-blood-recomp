"""One loaded NSO module as the generator and its analyses see it: image at a guest base, .text as words,
function seeds, and bounded-cache instruction lifting.

The function seeds and the .eh_frame_hdr reader are adapted from LAS Recomp tools/analyze.py and tools/gen.py
@ da35b83 (MIT, Copyright (c) 2026 Peiikai).
"""
import struct
from collections import OrderedDict

import numpy as np

from lifter import Insn, Lifter, Unsupported, hx
from nso import Nso, R_AARCH64_RELATIVE

LIFT_CACHE = 1 << 16  # lifted instructions kept per module; analyses revisit nearby addresses only


def _read_encoded(img, off, enc, pc_base):
    fmt, app = enc & 0x0F, enc & 0x70
    if fmt == 0x0B:  # sdata4
        v, size = struct.unpack_from('<i', img, off)[0], 4
    elif fmt == 0x03:  # udata4
        v, size = struct.unpack_from('<I', img, off)[0], 4
    elif fmt in (0x0C, 0x04):  # sdata8, udata8
        v, size = struct.unpack_from('<q' if fmt == 0x0C else '<Q', img, off)[0], 8
    else:
        raise ValueError(f'unsupported pointer encoding {enc:#x}')
    if app == 0x10:  # pcrel
        v += off
    elif app == 0x30:  # datarel
        v += pc_base
    return v, size


class Module:
    def __init__(self, name, path, base, simd='c', *, digest=False):
        self.name = name
        self.nso = Nso(str(path), digest=digest)
        self.base = base
        n = self.nso
        self.image = bytes(n.image)
        self.lo = base + n.text[0]
        self.hi = self.lo + n.text[1]
        self.refresh_words()
        self.lifter = Lifter(base, simd)
        self._cache = OrderedDict()
        self.longjmp_ranges = [(base + value, base + value + size)
                               for name, _, section, value, size in n.syms if section and name == 'longjmp']

    # ---- memory

    def refresh_words(self):
        """Rebind the text view after a checked lift-time image overlay."""
        self.words = np.frombuffer(self.image, dtype='<u4', count=(self.hi - self.lo) // 4,
                                   offset=self.lo - self.base)

    def in_text(self, a):
        return self.lo <= a < self.hi and a % 4 == 0

    def in_image(self, a, n=1):
        return self.base <= a and a + n <= self.base + len(self.image)

    def word(self, a):
        return int(self.words[(a - self.lo) >> 2])

    def read(self, a, n, signed=False):
        """Little-endian integer of n bytes at guest address a (unrelocated image)."""
        o = a - self.base
        return int.from_bytes(self.image[o:o + n], 'little', signed=signed)

    # ---- lifting

    def lift(self, a):
        """Lifted instruction at a; Unsupported becomes an rt_udf trap."""
        ins = self._cache.get(a)
        if ins is not None:
            self._cache.move_to_end(a)
            return ins
        try:
            ins = self.lifter.lift(self.word(a), a)
        except Unsupported as e:
            ins = Insn('trap', f'rt_udf(c, {hx(a)}); /* {e} */')
        self._cache[a] = ins
        if len(self._cache) > LIFT_CACHE:
            self._cache.popitem(last=False)
        return ins

    # ---- function seeds

    def setjmp_targets(self, starts):
        """Direct setjmp entries, including the AArch64 import veneers that name its GOT slot."""
        targets = {self.base + value for name, _, section, value, _ in self.nso.syms
                   if section and name == 'setjmp'}
        slots = {self.base + off for off, _, sym, _ in self.nso.relocs
                 if self.nso.syms[sym][0] == 'setjmp'}
        for a in starts:
            if a + 16 > self.hi:
                continue
            w = self.word(a)
            if w & 0x9F00001F != 0x90000010:  # ADRP x16
                continue
            ldr, add, br = (self.word(a + k) for k in (4, 8, 12))
            if ldr & 0xFFC003FF != 0xF9400211 or br != 0xD61F0220:
                continue
            imm = ((w >> 5 & 0x7FFFF) << 2) | (w >> 29 & 3)
            if imm & (1 << 20):
                imm -= 1 << 21
            page = (a & ~0xFFF) + (imm << 12)
            offset = (ldr >> 10 & 0xFFF) * 8
            if add == (0x91000210 | (offset << 10)) and page + offset in slots:
                targets.add(a)
        return targets

    def in_longjmp(self, a):
        return any(lo <= a < hi for lo, hi in self.longjmp_ranges)

    def eh_frame_records(self, image=None):
        """Original procedure starts and image offsets of their unwind records."""
        img, hdr = self.image if image is None else image, self.nso.eh_start
        if not hdr or hdr >= len(img):
            return
        _, ptr_enc, cnt_enc, tbl_enc = img[hdr:hdr + 4]
        off = hdr + 4
        _, sz = _read_encoded(img, off, ptr_enc, hdr)
        off += sz
        count, sz = _read_encoded(img, off, cnt_enc, hdr)
        off += sz
        for _ in range(count):
            loc, sz = _read_encoded(img, off, tbl_enc, hdr)
            off += sz
            record, sz = _read_encoded(img, off, tbl_enc, hdr)
            off += sz
            yield self.base + loc, record

    def eh_frame_functions(self):
        """Function starts from the original unwind header, as guest addresses."""
        return [start for start, _ in self.eh_frame_records()]

    def eh_frame_extent(self, entry):
        # Accept the original AArch64 authenticated-frame CIE with zRB,
        # four-byte PC-relative pointers and four-byte range. Other CIE
        # encodings do not nominate a procedure.
        img = self.nso.image
        for start, record in self.eh_frame_records(img):
            if start != entry:
                continue
            if not 0 <= record <= len(img) - 16:
                return None
            length, distance = struct.unpack_from('<II', img, record)
            cie = record + 4 - distance
            if (length < 12 or record + 4 + length > len(img)
                    or not 0 <= cie < record
                    or img[cie + 8:cie + 18] != b'\x01zRB\x00\x01\x7c\x1e\x01\x1b'):
                return None
            loc, _ = _read_encoded(img, record + 8, 0x1b, 0)
            size, _ = _read_encoded(img, record + 12, 0x0b, 0)
            end = entry + size
            if loc + self.base == entry and entry < end <= self.hi and end % 4 == 0:
                return end
            return None
        return None

    def seeds(self):
        """Known function starts: .eh_frame_hdr, exported FUNC symbols, R_AARCH64_RELATIVE targets in .text."""
        starts = set(self.eh_frame_functions())
        for _, info, shndx, value, _ in self.nso.syms:
            if shndx and (info & 0xF) == 2:
                starts.add(self.base + value)
        for _, typ, _, add in self.nso.relocs:
            if typ == R_AARCH64_RELATIVE:
                starts.add(self.base + add)
        return sorted(a for a in starts if self.in_text(a))
