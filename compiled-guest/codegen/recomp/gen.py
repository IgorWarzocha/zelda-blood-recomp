# Adapted from LAS Recomp tools/gen.py @ da35b83 (MIT, Copyright (c) 2026 Peiikai).
"""Discover ExeFS public guest entries and emit the checked Rust execution manifest.

Usage: gen.py --exefs build/extracted/v121/exefs --out generated/v121 [--modules main,subsdk0,sdk]
              [--patches FILE] [--execution-manifest]
"""
import argparse
import os
import sys
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'recomp'))

import execution_manifest  # noqa: E402
import patches  # noqa: E402
from layout import layout  # noqa: E402


# ------------------------------------------------------------------------------------------------ discovery

def _sext(v, n):
    v = v.astype(np.int64)
    return np.where(v & (1 << (n - 1)), v - (1 << n), v)


def discover(mod):
    """Function starts of mod as a sorted int64 array of word indices into mod.words, plus discovery statistics."""
    w = mod.words
    n = len(w)

    def idx(mask):
        return np.flatnonzero(mask).astype(np.int64)

    seeds = (np.asarray(mod.seeds(), dtype=np.int64) - mod.lo) >> 2

    # B and BL: imm26. BL targets are function starts; B targets join the fixpoint below.
    b_all = idx((w & 0x7C000000) == 0x14000000)
    imm = _sext(w[b_all] & 0x03FFFFFF, 26)
    is_bl = (w[b_all] >> 31).astype(bool)
    bl_tgt = b_all[is_bl] + imm[is_bl]
    br_src, br_tgt = [b_all[~is_bl]], [b_all[~is_bl] + imm[~is_bl]]
    # B.cond, CBZ/CBNZ: imm19 at bit 5. TBZ/TBNZ: imm14 at bit 5.
    for mask, val, nb in ((0xFE000010, 0x54000000, 19), (0x7E000000, 0x34000000, 19), (0x7E000000, 0x36000000, 14)):
        s = idx((w & mask) == val)
        br_src.append(s)
        br_tgt.append(s + _sext((w[s] >> 5) & ((1 << nb) - 1), nb))
    br_src, br_tgt = np.concatenate(br_src), np.concatenate(br_tgt)
    ok = (br_tgt >= 0) & (br_tgt < n)
    br_src, br_tgt = br_src[ok], br_tgt[ok]

    # ADR: pc + imm21. ADRP: page + (imm21 << 12), then ADD (imm, 64-bit, unshifted) of the same register within
    # 8 instructions. Targets must be aligned and in .text.
    def imm21(s):
        v = w[s]
        return _sext(((v >> 5) & 0x7FFFF) << 2 | ((v >> 29) & 3), 21)

    pc0 = np.int64(mod.lo)
    adr = idx((w & 0x9F000000) == 0x10000000)
    br = idx((w & 0xFFFFFC1F) == 0xD61F0000)
    nxt = np.searchsorted(br, adr)
    has_br = nxt < len(br)
    near = np.zeros(len(adr), dtype=bool)
    near[has_br] = br[nxt[has_br]] - adr[has_br] <= 16
    rd = w[adr] & 31
    for k in range(1, 5):
        x = w[np.minimum(adr + k, n - 1)]
        near |= (((x & 0xFF200000) == 0x8B000000) | ((x & 0xFFE00000) == 0x8B200000)) & (((x >> 5) & 31) == rd)
    adr = adr[~near]
    adr_bytes = pc0 + adr * 4 + imm21(adr)
    is_adrp = (w & 0x9F000000) == 0x90000000
    add = idx((w & 0xFFC00000) == 0x91000000)
    rn = ((w[add] >> 5) & 31).astype(np.int64)
    found = np.full(len(add), -1, dtype=np.int64)
    for k in range(1, 9):
        p = add - k
        cand = (found < 0) & (p >= 0)
        pc = np.where(cand, p, 0)
        cand &= is_adrp[pc] & ((w[pc] & 31).astype(np.int64) == rn)
        found[cand] = p[cand]
    hit = found >= 0
    p = found[hit]
    page = ((pc0 + p * 4) & ~np.int64(0xFFF)) + (imm21(p) << 12)
    add_bytes = page + ((w[add[hit]] >> 10) & 0xFFF).astype(np.int64)
    mat = np.concatenate([adr_bytes, add_bytes])
    mat = mat[(mat >= mod.lo) & (mat < mod.hi) & (mat % 4 == 0)]
    mat = (mat - pc0) >> 2

    bl_tgt = bl_tgt[(bl_tgt >= 0) & (bl_tgt < n)]
    starts = np.unique(np.concatenate([seeds, bl_tgt, mat]))
    stats = {'seeds': int(len(seeds)), 'bl_targets': int(len(np.unique(bl_tgt))),
             'materialised_targets': int(len(np.unique(mat))), 'initial_starts': int(len(starts))}

    rounds = 0
    while True:
        rounds += 1
        f = np.searchsorted(starts, br_src, side='right') - 1
        live = f >= 0
        f = np.where(live, f, 0)
        lo = starts[f]
        hi = np.where(f + 1 < len(starts), starts[np.minimum(f + 1, len(starts) - 1)], n)
        out = live & ((br_tgt < lo) | (br_tgt >= hi))
        new = np.setdiff1d(br_tgt[out], starts, assume_unique=False)
        if not len(new):
            break
        starts = np.union1d(starts, new)
    stats['rounds'] = rounds
    stats['functions'] = int(len(starts))
    return starts, stats


def write_if_changed(path, text):
    """Atomic write; leaves mtime untouched when file bytes match."""
    data = text.encode()
    try:
        if path.stat().st_size == len(data) and path.read_bytes() == data:
            return False
    except FileNotFoundError:
        pass
    tmp = path.with_name(f'.{path.name}.{os.getpid()}.tmp')
    tmp.write_bytes(data)
    try:
        for i in range(120):
            try:
                os.replace(tmp, path)
                break
            except OSError as e:
                if i == 119 or isinstance(e, FileNotFoundError):
                    raise
                time.sleep(0.25)
    except OSError:
        tmp.unlink(missing_ok=True)
        raise
    return True


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('--exefs', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--modules', default='main,subsdk0,sdk')
    ap.add_argument('--patches', type=Path, help='code patch table (recomp/patches.py)')
    ap.add_argument('--execution-manifest', action='store_true', default=True,
                    help='emit the checked guest execution manifest (default and only mode)')
    args = ap.parse_args()

    mods = layout(args.exefs)
    table = patches.load(args.patches, mods) if args.patches else patches.Table()
    want = args.modules.split(',')
    unknown = set(want) - {n for n, _, _ in mods}
    if unknown:
        raise SystemExit(f'not in {args.exefs}: {", ".join(sorted(unknown))}')
    omitted = (table.images.keys() | table.builds.keys()) - set(want)
    if omitted:
        raise patches.PatchError(f'guarded image modules must be generated: {", ".join(sorted(omitted))}')
    execution_manifest.write(args.exefs, args.out, mods, want, table, discover, write_if_changed)
    return 0


if __name__ == '__main__':
    sys.exit(main())
