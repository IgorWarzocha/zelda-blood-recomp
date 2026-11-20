# Adapted from LAS Recomp tools/lifter.py @ da35b83 (MIT, Copyright (c) 2026 Peiikai).
"""Instruction results, bit decoding and register expressions used by both lifters."""
# Cpu struct offsets (must match runtime/cpu.h)
OFF_X = 0
OFF_SP = 256
OFF_PC = 264
OFF_NZCV = 272
OFF_V = 512

COND_NAMES = ['eq', 'ne', 'cs', 'cc', 'mi', 'pl', 'vs', 'vc', 'hi', 'ls', 'ge', 'lt', 'gt', 'le', 'al', 'nv']
SCRATCH = [9, 10, 11, 12, 13, 14, 15, 16, 17]


class Unsupported(Exception):
    pass


def bits(w, lo, n):
    return (w >> lo) & ((1 << n) - 1)


def sext(v, n):
    return v - (1 << n) if v & (1 << (n - 1)) else v


def ones(n):
    return (1 << n) - 1


def ror(v, r, size):
    r %= size
    return ((v >> r) | (v << (size - r))) & ones(size) if r else v


def replicate(v, esize, size):
    out = 0
    for i in range(0, size, esize):
        out |= v << i
    return out


def decode_bit_masks(N, imms, immr, size, immediate):
    x = (N << 6) | (~imms & 0x3F)
    if x == 0:
        raise Unsupported('reserved bitmask')
    length = x.bit_length() - 1
    if length < 1:
        raise Unsupported('reserved bitmask')
    levels = ones(length)
    if immediate and (imms & levels) == levels:
        raise Unsupported('reserved bitmask')
    S = imms & levels
    R = immr & levels
    diff = (S - R) & 0x3F
    esize = 1 << length
    d = diff & ones(length)
    welem = ones(S + 1)
    telem = ones(d + 1)
    wmask = replicate(ror(welem, R, esize), esize, size)
    tmask = replicate(telem, esize, size)
    return wmask, tmask


def hx(v):
    return f'0x{v:x}ull'


# ---------------------------------------------------------------- register helpers

def X(r):
    return '0ull' if r == 31 else f'c->x[{r}]'


def XS(r):
    return 'c->sp' if r == 31 else f'c->x[{r}]'


def W(r):
    return '0u' if r == 31 else f'(uint32_t)c->x[{r}]'


def WS(r):
    return '(uint32_t)c->sp' if r == 31 else f'(uint32_t)c->x[{r}]'


def R(sf, r, sp=False):
    if sf:
        return XS(r) if sp else X(r)
    return WS(r) if sp else W(r)


def set_reg(sf, r, expr, sp=False):
    """Statement writing expr to Rd (zero-extending 32-bit results)."""
    if r == 31 and not sp:
        return f'(void)({expr});'
    dst = 'c->sp' if r == 31 else f'c->x[{r}]'
    if sf:
        return f'{dst} = (uint64_t)({expr});'
    return f'{dst} = (uint32_t)({expr});'


def shift_expr(sf, val, typ, amt):
    if amt == 0 and typ != 3:
        return val
    if typ == 0:
        return f'({val} << {amt})'
    if typ == 1:
        return f'({val} >> {amt})'
    if typ == 2:
        return f'(uint64_t)((int64_t){val} >> {amt})' if sf else f'(uint32_t)((int32_t){val} >> {amt})'
    return f'ROR{64 if sf else 32}({val}, {amt})'


def extend_expr(r, option, shift):
    base = X(r)
    e = {
        0: f'(uint64_t)(uint8_t){base}',
        1: f'(uint64_t)(uint16_t){base}',
        2: f'(uint64_t)(uint32_t){base}',
        3: base,
        4: f'(uint64_t)(int64_t)(int8_t){base}',
        5: f'(uint64_t)(int64_t)(int16_t){base}',
        6: f'(uint64_t)(int64_t)(int32_t){base}',
        7: base,
    }[option]
    return f'({e} << {shift})' if shift else e


# ---------------------------------------------------------------- instruction classes

class Insn:
    """Result of lifting one instruction."""
    __slots__ = ('kind', 'code', 'target', 'cond', 'asm')

    def __init__(self, kind, code='', target=None, cond=None, asm=None):
        self.kind = kind      # 'op', 'asm', 'b', 'bcond', 'bl', 'blr', 'br', 'ret', 'trap'
        self.code = code      # C statements (for 'op'), or condition expr for 'bcond'
        self.target = target  # branch target (int) or register expr
        self.cond = cond
        self.asm = asm        # AsmInsn for 'asm'


class AsmInsn:
    """An FP/SIMD instruction to pass through as inline asm."""
    __slots__ = ('word', 'vregs', 'gprs', 'flags', 'consts')

    def __init__(self, word, vregs, gprs, flags=False, consts=None):
        self.word = word
        self.vregs = vregs    # set of V register numbers touched
        self.gprs = gprs      # list of (bit position, guest reg or 'sp')
        self.flags = flags
        self.consts = consts or []  # list of (bit position, constant) loaded into scratch
